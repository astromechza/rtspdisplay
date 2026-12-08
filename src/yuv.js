// Draws I420 frames (as produced by src-tauri/src/frame.rs) onto a <canvas>.
//
// Frame layout: u32 LE width, u32 LE height, then Y (w*h), U and V (w/2 * h/2) planes.
// Colour conversion is full-range BT.601, matching the previous JPEG path.
//
// WebGL does the YUV→RGB conversion and scaling on the GPU. If WebGL is not
// available, a canvas 2D fallback converts in JS so the display never goes blank.

const HEADER_LEN = 8;

function parseFrame(buf) {
  const view = new DataView(buf);
  const width = view.getUint32(0, true);
  const height = view.getUint32(4, true);
  const uvWidth = width >> 1;
  const uvHeight = height >> 1;
  const ySize = width * height;
  const uvSize = uvWidth * uvHeight;
  return {
    width, height, uvWidth, uvHeight,
    y: new Uint8Array(buf, HEADER_LEN, ySize),
    u: new Uint8Array(buf, HEADER_LEN + ySize, uvSize),
    v: new Uint8Array(buf, HEADER_LEN + ySize + uvSize, uvSize),
  };
}

function resizeCanvas(canvas, frame) {
  if (canvas.width !== frame.width || canvas.height !== frame.height) {
    canvas.width = frame.width;
    canvas.height = frame.height;
    return true;
  }
  return false;
}

const VERTEX_SHADER = `
attribute vec2 a_pos;
varying vec2 v_coord;
void main() {
  v_coord = vec2((a_pos.x + 1.0) * 0.5, (1.0 - a_pos.y) * 0.5);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}`;

const FRAGMENT_SHADER = `
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
varying vec2 v_coord;
uniform sampler2D u_y;
uniform sampler2D u_u;
uniform sampler2D u_v;
void main() {
  float y = texture2D(u_y, v_coord).r;
  float u = texture2D(u_u, v_coord).r - 0.5;
  float v = texture2D(u_v, v_coord).r - 0.5;
  gl_FragColor = vec4(
    y + 1.402 * v,
    y - 0.344136 * u - 0.714136 * v,
    y + 1.772 * u,
    1.0);
}`;

function compileShader(gl, type, source) {
  const shader = gl.createShader(type);
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    throw new Error(`shader compile failed: ${gl.getShaderInfoLog(shader)}`);
  }
  return shader;
}

function webglRenderer(canvas, gl) {
  const program = gl.createProgram();
  gl.attachShader(program, compileShader(gl, gl.VERTEX_SHADER, VERTEX_SHADER));
  gl.attachShader(program, compileShader(gl, gl.FRAGMENT_SHADER, FRAGMENT_SHADER));
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    throw new Error(`program link failed: ${gl.getProgramInfoLog(program)}`);
  }
  gl.useProgram(program);

  // Full-screen quad as a triangle strip.
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
  const posLoc = gl.getAttribLocation(program, 'a_pos');
  gl.enableVertexAttribArray(posLoc);
  gl.vertexAttribPointer(posLoc, 2, gl.FLOAT, false, 0, 0);

  // Planes are tightly packed, so rows are not 4-byte aligned in general.
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

  const textures = ['u_y', 'u_u', 'u_v'].map((name, unit) => {
    const tex = gl.createTexture();
    gl.activeTexture(gl.TEXTURE0 + unit);
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.uniform1i(gl.getUniformLocation(program, name), unit);
    return tex;
  });

  function upload(unit, width, height, data, realloc) {
    gl.activeTexture(gl.TEXTURE0 + unit);
    gl.bindTexture(gl.TEXTURE_2D, textures[unit]);
    if (realloc) {
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.LUMINANCE, width, height, 0,
        gl.LUMINANCE, gl.UNSIGNED_BYTE, data);
    } else {
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, width, height,
        gl.LUMINANCE, gl.UNSIGNED_BYTE, data);
    }
  }

  const debugInfo = gl.getExtension('WEBGL_debug_renderer_info');
  const name = gl.getParameter(debugInfo ? debugInfo.UNMASKED_RENDERER_WEBGL : gl.RENDERER);

  return {
    name: `WebGL: ${name}`,
    draw(buf) {
      const f = parseFrame(buf);
      const realloc = resizeCanvas(canvas, f);
      if (realloc) gl.viewport(0, 0, f.width, f.height);
      upload(0, f.width, f.height, f.y, realloc);
      upload(1, f.uvWidth, f.uvHeight, f.u, realloc);
      upload(2, f.uvWidth, f.uvHeight, f.v, realloc);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    },
  };
}

function canvas2dRenderer(canvas) {
  const ctx = canvas.getContext('2d');
  let image = null;

  return {
    name: '2D (no WebGL)',
    draw(buf) {
      const f = parseFrame(buf);
      if (resizeCanvas(canvas, f) || !image) {
        image = ctx.createImageData(f.width, f.height);
      }
      const out = image.data;
      for (let row = 0; row < f.height; row++) {
        const uvRow = (row >> 1) * f.uvWidth;
        for (let col = 0; col < f.width; col++) {
          const y = f.y[row * f.width + col];
          const u = f.u[uvRow + (col >> 1)] - 128;
          const v = f.v[uvRow + (col >> 1)] - 128;
          const i = (row * f.width + col) * 4;
          out[i] = y + 1.402 * v;                       // Uint8ClampedArray clamps
          out[i + 1] = y - 0.344136 * u - 0.714136 * v;
          out[i + 2] = y + 1.772 * u;
          out[i + 3] = 255;
        }
      }
      ctx.putImageData(image, 0, 0);
    },
  };
}

// eslint-disable-next-line no-unused-vars
function createYuvRenderer(canvas) {
  const gl = canvas.getContext('webgl', {
    alpha: false, antialias: false, depth: false, stencil: false,
  });
  if (gl) {
    try {
      return webglRenderer(canvas, gl);
    } catch (e) {
      console.error('WebGL renderer failed, falling back to 2D', e);
      // A canvas that has a WebGL context cannot also get a 2D one.
      const fresh = canvas.cloneNode(false);
      canvas.replaceWith(fresh);
      return canvas2dRenderer(fresh);
    }
  }
  return canvas2dRenderer(canvas);
}
