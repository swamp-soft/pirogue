//! Immutable model VBO and two-plane video textures, owned by the eframe GL
//! context. Only the paint callback and explicit context teardown touch GL.
use eframe::{
    egui, egui_glow,
    glow::{self as gl, HasContext},
};
use glam::{Mat3, Mat4};
use pirogue::preview::{scene::Scene, video::Frame};
use std::sync::{Arc, Mutex, Weak};

const MESH_VERT: &str = r#"
layout(location = 0) in vec3 pos;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec3 albedo;
uniform mat4 mvp;
uniform mat3 rotation;
out vec3 N;
out vec3 base;
out vec3 edges;
void main() {
    gl_Position = mvp * vec4(pos, 1.0);
    N = rotation * normal;
    base = albedo;
    edges = vec3(0.0);
    edges[gl_VertexID % 3] = 1.0;
}
"#;
const MESH_FRAG: &str = r#"
in vec3 N;
in vec3 base;
in vec3 edges;
uniform int mode;
out vec4 color;
void main() {
    vec3 n = normalize(N);
    if (n.z < 0.0) n = -n;
    vec3 l = normalize(vec3(-0.52,0.76,0.6));
    vec3 h = normalize(l + vec3(0.,0.,1.));
    vec3 fill = vec3(0.17,0.20,0.26) + max(n.y, 0.0) * 0.16;
    vec3 diffuse = base*(fill + max(dot(n,l),0.0)*0.9);
    vec3 lit = diffuse + pow(max(dot(n,h),0.0),48.)*0.28;
    lit += vec3(0.21,0.32,0.46) * pow(1.0-max(n.z,0.),3.5);
    vec3 rgb = pow(max(lit, vec3(0.0)), vec3(1.0/2.2));
    vec3 d = smoothstep(vec3(0.0),1.35*fwidth(edges),edges);
    if (mode == 1) rgb = mix(vec3(0.04,0.08,0.13),rgb,min(min(d.x,d.y),d.z));
    if (mode == 2) rgb = n*0.5+0.5;
    color = vec4(rgb,1.0);
}
"#;
const VIDEO_VERT: &str = r#"
out vec2 uv;
void main(){
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    uv = vec2(p.x, 1.0-p.y);
    gl_Position = vec4(p*2.0-1.0,0.,1.);
}
"#;
const VIDEO_FRAG: &str = r#"
in vec2 uv;
uniform sampler2D luma;
uniform sampler2D chroma;
out vec4 color;
void main(){
    float y=(texture(luma,uv).r*255.-16.)/219.;
    vec2 c=(texture(chroma,uv).rg*255.-128.)/224.;
    vec3 rgb=vec3(y+1.5748*c.y,y-0.187324*c.x-0.468124*c.y,y+1.8556*c.x);
    color=vec4(clamp(rgb,0.,1.),1.);
}
"#;

pub enum Draw {
    Model {
        data: Arc<Scene>,
        mvp: Mat4,
        rotation: Mat3,
        mode: i32,
    },
    Video(Arc<Frame>),
}

#[derive(Default)]
pub struct Gpu(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    device: Option<Device>,
    error: Option<String>,
}
impl Gpu {
    pub fn show(&self, ui: &egui::Ui, rect: egui::Rect, draw: Draw) -> Result<(), String> {
        if let Some(err) = &self.0.lock().map_err(|_| "Renderer unavailable")?.error {
            return Err(err.clone());
        }
        let shared = self.0.clone();
        let ctx = ui.ctx().clone();
        let cb = egui_glow::CallbackFn::new(move |_, painter| {
            if let Ok(mut state) = shared.lock()
                && state.error.is_none()
                && let Err(err) = state.paint(painter.gl(), &draw)
            {
                state.error = Some(err);
                ctx.request_repaint();
            }
        });
        ui.painter().with_clip_rect(rect).add(egui::PaintCallback {
            rect,
            callback: Arc::new(cb),
        });
        Ok(())
    }
    pub fn clear(&self, gl: &gl::Context) {
        if let Ok(mut state) = self.0.lock() {
            if let Some(dev) = state.device.take() {
                dev.destroy(gl)
            }
            state.error = None;
        }
    }
}
impl State {
    fn paint(&mut self, gl: &gl::Context, draw: &Draw) -> Result<(), String> {
        let video = matches!(draw, Draw::Video(_));
        if self
            .device
            .as_ref()
            .is_some_and(|dev| dev.planes.is_some() != video)
            && let Some(dev) = self.device.take()
        {
            dev.destroy(gl)
        }
        if self.device.is_none() {
            self.device = Some(Device::new(gl, video)?);
        }
        let Some(dev) = &mut self.device else {
            return Err("No active renderer".into());
        };
        dev.draw(gl, draw)
    }
}

struct Device {
    program: gl::Program,
    vao: gl::VertexArray,
    vbo: Option<gl::Buffer>,
    planes: Option<[gl::Texture; 2]>,
    image: Weak<Frame>,
    size: [u32; 2],
    mesh: Weak<Scene>,
}

fn compile(gl: &gl::Context, vert: &str, frag: &str) -> Result<gl::Program, String> {
    let version = if gl.version().is_embedded {
        "#version 300 es\nprecision highp float;\nprecision highp int;\n"
    } else {
        "#version 330 core\n"
    };
    // SAFETY: the egui paint callback holds the current GL context. All names
    // below are created by this context and only used before their deletion.
    unsafe {
        let program = gl.create_program()?;
        for (ty, source) in [(gl::VERTEX_SHADER, vert), (gl::FRAGMENT_SHADER, frag)] {
            let shader = match gl.create_shader(ty) {
                Ok(s) => s,
                Err(e) => {
                    gl.delete_program(program);
                    return Err(e);
                }
            };
            gl.shader_source(shader, &format!("{version}{source}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let err = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                gl.delete_program(program);
                return Err(format!("Graphics shader unavailable · {err}"));
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            let err = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(format!("Graphics program unavailable · {err}"));
        }
        Ok(program)
    }
}
impl Device {
    fn new(gl: &gl::Context, video: bool) -> Result<Self, String> {
        let program = if video {
            compile(gl, VIDEO_VERT, VIDEO_FRAG)?
        } else {
            compile(gl, MESH_VERT, MESH_FRAG)?
        };
        // SAFETY: all resources are created in the current callback context
        // and the error paths release every successfully allocated name.
        unsafe {
            let vao = match gl.create_vertex_array() {
                Ok(name) => name,
                Err(e) => {
                    gl.delete_program(program);
                    return Err(e);
                }
            };
            let mut dev = Self {
                program,
                vao,
                vbo: None,
                planes: None,
                image: Weak::new(),
                size: [0, 0],
                mesh: Weak::new(),
            };
            if video {
                let y = match gl.create_texture() {
                    Ok(t) => t,
                    Err(e) => {
                        dev.destroy(gl);
                        return Err(e);
                    }
                };
                let uv = match gl.create_texture() {
                    Ok(t) => t,
                    Err(e) => {
                        gl.delete_texture(y);
                        dev.destroy(gl);
                        return Err(e);
                    }
                };
                dev.planes = Some([y, uv]);
            } else {
                dev.vbo = Some(match gl.create_buffer() {
                    Ok(buf) => buf,
                    Err(e) => {
                        dev.destroy(gl);
                        return Err(e);
                    }
                });
            }
            Ok(dev)
        }
    }
    fn destroy(self, gl: &gl::Context) {
        // SAFETY: called once, from the context which owns these resources.
        unsafe {
            if let Some(planes) = self.planes {
                for t in planes {
                    gl.delete_texture(t)
                }
            }
            if let Some(buf) = self.vbo {
                gl.delete_buffer(buf)
            }
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.program);
        }
    }
    fn draw(&mut self, gl: &gl::Context, draw: &Draw) -> Result<(), String> {
        // SAFETY: eframe sets viewport, clip and a current GL context for this
        // exclusive synchronous callback. The painter rebinds its own state
        // afterwards. Restore additional state (depth, unpack and texture units).
        unsafe {
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.disable(gl::BLEND);
            let result = match draw {
                Draw::Video(frame) => self.video(gl, frame),
                Draw::Model {
                    data,
                    mvp,
                    rotation,
                    mode,
                } => self.model(gl, data, *mvp, *rotation, *mode),
            };
            gl.bind_vertex_array(None);
            gl.use_program(None);
            gl.enable(gl::BLEND);
            let err = gl.get_error();
            if err != gl::NO_ERROR {
                return Err(format!("OpenGL error 0x{err:04x}"));
            }
            result
        }
    }
    fn model(
        &mut self,
        gl: &gl::Context,
        data: &Arc<Scene>,
        mvp: Mat4,
        rotation: Mat3,
        mode: i32,
    ) -> Result<(), String> {
        let count = i32::try_from(data.vertices.len()).map_err(|_| "Model is too large")?;
        let Some(buf) = self.vbo else {
            return Err("Vertex buffer unavailable".into());
        };
        // SAFETY: each vertex is exactly nine contiguous f32 values. Attributes
        // are three in-bounds vec3 ranges of stride 36. The upload copies the
        // entire immutable slice; draw count never exceeds its vertex count.
        unsafe {
            if !self.mesh.ptr_eq(&Arc::downgrade(data)) {
                gl.bind_buffer(gl::ARRAY_BUFFER, Some(buf));
                gl.buffer_data_u8_slice(
                    gl::ARRAY_BUFFER,
                    bytemuck::cast_slice(&data.vertices),
                    gl::STATIC_DRAW,
                );
                for i in 0..3 {
                    gl.vertex_attrib_pointer_f32(i, 3, gl::FLOAT, false, 36, 12 * i as i32);
                    gl.enable_vertex_attrib_array(i);
                }
                gl.bind_buffer(gl::ARRAY_BUFFER, None);
                if gl.get_error() != gl::NO_ERROR {
                    return Err("GPU could not store this model".into());
                }
                self.mesh = Arc::downgrade(data);
            }
            gl.uniform_matrix_4_f32_slice(
                gl.get_uniform_location(self.program, "mvp").as_ref(),
                false,
                &mvp.to_cols_array(),
            );
            gl.uniform_matrix_3_f32_slice(
                gl.get_uniform_location(self.program, "rotation").as_ref(),
                false,
                &rotation.to_cols_array(),
            );
            gl.uniform_1_i32(gl.get_uniform_location(self.program, "mode").as_ref(), mode);
            gl.enable(gl::DEPTH_TEST);
            gl.depth_mask(true);
            gl.clear(gl::DEPTH_BUFFER_BIT);
            gl.draw_arrays(gl::TRIANGLES, 0, count);
            gl.disable(gl::DEPTH_TEST);
        }
        Ok(())
    }

    fn video(&mut self, gl: &gl::Context, frame: &Arc<Frame>) -> Result<(), String> {
        let Some(planes) = self.planes else {
            return Err("Video textures unavailable".into());
        };
        let [w, h] = frame.size;
        if ![w, h]
            .into_iter()
            .all(|s| (2..=3840).contains(&s) && s % 2 == 0)
            || frame.nv12.len() != (w * h * 3 / 2) as usize
        {
            return Err("Invalid frame size".into());
        }
        let (y, uv) = frame.nv12.split_at((w * h) as usize);
        let same = self.image.ptr_eq(&Arc::downgrade(frame));
        // SAFETY: size and even dimensions were checked. With unpack alignment
        // one, Y uses w*h bytes of R8 and UV uses (w/2)*(h/2)*2 bytes of RG8.
        // Texture data stays alive until each synchronous upload returns.
        unsafe {
            let alignment = gl.get_parameter_i32(gl::UNPACK_ALIGNMENT);
            gl.pixel_store_i32(gl::UNPACK_ALIGNMENT, 1);
            for (i, tex) in planes.into_iter().enumerate() {
                let (name, format, internal, pixels) = if i == 0 {
                    ("luma", gl::RED, gl::R8, y)
                } else {
                    ("chroma", gl::RG, gl::RG8, uv)
                };
                let (width, height) = ((w >> i) as i32, (h >> i) as i32);
                gl.active_texture(gl::TEXTURE0 + i as u32);
                gl.bind_texture(gl::TEXTURE_2D, Some(tex));
                let buf = gl::PixelUnpackData::Slice(Some(pixels));
                if frame.size != self.size {
                    for k in [gl::TEXTURE_MAG_FILTER, gl::TEXTURE_MIN_FILTER] {
                        gl.tex_parameter_i32(gl::TEXTURE_2D, k, gl::LINEAR as i32);
                    }
                    for k in [gl::TEXTURE_WRAP_S, gl::TEXTURE_WRAP_T] {
                        gl.tex_parameter_i32(gl::TEXTURE_2D, k, gl::CLAMP_TO_EDGE as i32);
                    }
                    gl.tex_image_2d(
                        gl::TEXTURE_2D,
                        0,
                        internal as i32,
                        width,
                        height,
                        0,
                        format,
                        gl::UNSIGNED_BYTE,
                        buf,
                    );
                } else if !same {
                    gl.tex_sub_image_2d(
                        gl::TEXTURE_2D,
                        0,
                        0,
                        0,
                        width,
                        height,
                        format,
                        gl::UNSIGNED_BYTE,
                        buf,
                    );
                }
                gl.uniform_1_i32(
                    gl.get_uniform_location(self.program, name).as_ref(),
                    i as i32,
                );
            }
            self.size = frame.size;
            self.image = Arc::downgrade(frame);
            gl.pixel_store_i32(gl::UNPACK_ALIGNMENT, alignment);
            gl.draw_arrays(gl::TRIANGLES, 0, 3);
            gl.bind_texture(gl::TEXTURE_2D, None);
            gl.active_texture(gl::TEXTURE0);
            gl.bind_texture(gl::TEXTURE_2D, None);
        }
        Ok(())
    }
}
