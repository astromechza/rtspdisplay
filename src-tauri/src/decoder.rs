//! Thin wrapper around openh264-sys2 that enables error concealment.
//!
//! The `openh264` Rust crate's `Decoder` defaults to `ERROR_CON_DISABLE` and
//! doesn't expose a setter.  With error concealment disabled, OpenH264 returns
//! `dsOutOfMemory` (0x4000) on certain P-frames when its internal reference
//! buffer management runs into trouble.  With `ERROR_CON_FRAME_COPY` enabled
//! the decoder copies the previous frame instead of failing, letting the
//! reference chain survive until the next IDR.

use std::os::raw::{c_int, c_long, c_uchar, c_void};
use std::ptr;

use anyhow::{anyhow, Result};
use openh264_sys2::{
    ISVCDecoder, ISVCDecoderVtbl, SBufferInfo, SDecodingParam, SVideoProperty,
    source::APILoader, DECODER_OPTION_ERROR_CON_IDC,
    DECODER_OPTION_TRACE_LEVEL, ERROR_CON_FRAME_COPY,
};

/// H.264 decoder with error concealment enabled.
pub struct Decoder {
    ptr: *mut ISVCDecoder,
}

// SAFETY: The underlying C decoder is not thread-safe, but we only access it
// from a single async task (no Send across threads).  Mark Send so it can live
// in the async task's state.
unsafe impl Send for Decoder {}

impl Decoder {
    /// Create a new decoder with `ERROR_CON_FRAME_COPY` error concealment.
    pub fn new() -> Result<Self> {
        unsafe {
            let mut ptr: *mut ISVCDecoder = ptr::null_mut();
            let ret = APILoader::WelsCreateDecoder(&mut ptr);
            if ret != 0 || ptr.is_null() {
                return Err(anyhow!("APILoader::WelsCreateDecoder failed ({})", ret));
            }

            let vtbl: &ISVCDecoderVtbl = &*(*ptr);

            // Initialise with error concealment enabled.
            let mut params: SDecodingParam = std::mem::zeroed();
            params.eEcActiveIdc = ERROR_CON_FRAME_COPY;
            params.sVideoProperty = SVideoProperty {
                size: std::mem::size_of::<SVideoProperty>() as u32,
                eVideoBsType: 0, // VIDEO_BITSTREAM_AVC
            };

            let init = vtbl.Initialize.ok_or_else(|| anyhow!("Initialize is null"))?;
            let ret = init(ptr, &params);
            if ret != 0 {
                APILoader::WelsDestroyDecoder(ptr);
                return Err(anyhow!("Decoder Initialize failed ({})", ret));
            }

            // Also set error concealment via SetOption (belt-and-suspenders).
            if let Some(set_option) = vtbl.SetOption {
                let mut ec: c_int = ERROR_CON_FRAME_COPY;
                set_option(
                    ptr,
                    DECODER_OPTION_ERROR_CON_IDC,
                    &mut ec as *mut c_int as *mut c_void,
                );
            }

            // Suppress console logging.
            if let Some(set_option) = vtbl.SetOption {
                let mut level: c_int = 1 << 4; // WELS_LOG_QUIET
                set_option(
                    ptr,
                    DECODER_OPTION_TRACE_LEVEL,
                    &mut level as *mut c_int as *mut c_void,
                );
            }

            Ok(Self { ptr })
        }
    }

    /// Decode an Annex-B buffer.  Returns `Some(DecodedFrame)` when a picture
    /// is ready, `None` when the decoder consumed the data but hasn't produced
    /// output yet (e.g. SPS/PPS-only packets).
    pub fn decode<'a>(&'a mut self, data: &[u8]) -> Result<Option<DecodedFrame<'a>>> {
        unsafe {
            let vtbl: &ISVCDecoderVtbl = &*(*self.ptr);
            let decode_fn = vtbl
                .DecodeFrameNoDelay
                .ok_or_else(|| anyhow!("DecodeFrameNoDelay is null"))?;

            let mut buf_info: SBufferInfo = std::mem::zeroed();
            let state: c_long = decode_fn(
                self.ptr,
                data.as_ptr() as *const c_uchar,
                data.len() as c_int,
                buf_info.pDst.as_mut_ptr(),
                &mut buf_info,
            ) as c_long;

            if buf_info.iBufferStatus == 1 {
                let sys = buf_info.UsrData.sSystemBuffer;
                let width = sys.iWidth as usize;
                let height = sys.iHeight as usize;
                let y_stride = sys.iStride[0] as usize;
                let uv_stride = sys.iStride[1] as usize;

                Ok(Some(DecodedFrame {
                    y: std::slice::from_raw_parts(buf_info.pDst[0], y_stride * height),
                    u: std::slice::from_raw_parts(buf_info.pDst[1], uv_stride * (height / 2)),
                    v: std::slice::from_raw_parts(buf_info.pDst[2], uv_stride * (height / 2)),
                    width,
                    height,
                    y_stride,
                    uv_stride,
                    state,
                }))
            } else {
                if state != 0 {
                    tracing::debug!("decode: no output, state={:#06x}", state);
                }
                Ok(None)
            }
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            let vtbl: &ISVCDecoderVtbl = &*(*self.ptr);
            if let Some(uninit) = vtbl.Uninitialize {
                uninit(self.ptr);
            }
            APILoader::WelsDestroyDecoder(self.ptr);
        }
    }
}

/// A decoded YUV 4:2:0 frame with plane pointers borrowed from the decoder.
pub struct DecodedFrame<'a> {
    y: &'a [u8],
    u: &'a [u8],
    v: &'a [u8],
    width: usize,
    height: usize,
    y_stride: usize,
    uv_stride: usize,
    /// Raw DECODING_STATE bitmask from OpenH264.
    pub state: c_long,
}

impl DecodedFrame<'_> {
    pub fn width(&self) -> usize {
        self.width
    }
    pub fn height(&self) -> usize {
        self.height
    }

    /// Convert YUV 4:2:0 to packed RGB8 (BT.601 conversion).
    pub fn write_rgb8(&self, out: &mut [u8]) {
        let w = self.width;
        let h = self.height;
        assert!(out.len() >= w * h * 3);
        for row in 0..h {
            for col in 0..w {
                let y_val = self.y[row * self.y_stride + col] as i32;
                let u_val = self.u[(row / 2) * self.uv_stride + (col / 2)] as i32 - 128;
                let v_val = self.v[(row / 2) * self.uv_stride + (col / 2)] as i32 - 128;

                let r = y_val + ((91881 * v_val) >> 16);
                let g = y_val - ((22554 * u_val + 46802 * v_val) >> 16);
                let b = y_val + ((116130 * u_val) >> 16);

                let idx = (row * w + col) * 3;
                out[idx] = r.clamp(0, 255) as u8;
                out[idx + 1] = g.clamp(0, 255) as u8;
                out[idx + 2] = b.clamp(0, 255) as u8;
            }
        }
    }

    /// Size in bytes needed for the RGB8 output buffer.
    pub fn rgb8_len(&self) -> usize {
        self.width * self.height * 3
    }
}
