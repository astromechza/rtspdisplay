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
    DECODER_OPTION_TRACE_LEVEL, ERROR_CON_FRAME_COPY, WELS_LOG_QUIET,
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

            // Suppress OpenH264's native console logging.
            if let Some(set_option) = vtbl.SetOption {
                let mut level: c_int = WELS_LOG_QUIET as c_int;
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

    /// Size in bytes of the packed I420 planes written by [`Self::write_i420`].
    pub fn i420_len(&self) -> usize {
        let (uv_w, uv_h) = (self.width / 2, self.height / 2);
        self.width * self.height + 2 * uv_w * uv_h
    }

    /// Append the Y, U, V planes to `out` with stride padding removed.
    /// Layout: Y rows (width each), then U rows (width/2 each), then V rows.
    pub fn write_i420(&self, out: &mut Vec<u8>) {
        let (w, h) = (self.width, self.height);
        let (uv_w, uv_h) = (w / 2, h / 2);
        out.reserve(self.i420_len());
        for row in 0..h {
            out.extend_from_slice(&self.y[row * self.y_stride..][..w]);
        }
        for plane in [self.u, self.v] {
            for row in 0..uv_h {
                out.extend_from_slice(&plane[row * self.uv_stride..][..uv_w]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_i420_strips_stride_padding() {
        // 4x2 frame, Y stride 6, UV stride 3 (padding bytes are 0xEE).
        let y = [1, 2, 3, 4, 0xEE, 0xEE, 5, 6, 7, 8, 0xEE, 0xEE];
        let u = [10, 11, 0xEE];
        let v = [20, 21, 0xEE];
        let frame = DecodedFrame {
            y: &y,
            u: &u,
            v: &v,
            width: 4,
            height: 2,
            y_stride: 6,
            uv_stride: 3,
            state: 0,
        };
        let mut out = vec![0xAA];
        frame.write_i420(&mut out);
        assert_eq!(out, [0xAA, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 20, 21]);
        assert_eq!(frame.i420_len(), 12);
    }
}
