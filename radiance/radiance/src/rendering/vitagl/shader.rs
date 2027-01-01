use std::ffi::CString;

use crate::rendering::{ProgramSpec, Shader, VertexComponents, VitaGlProgramArtifacts};

pub struct VitaGLShader {
    name: String,
    vertex_shader: u32,
    fragment_shader: u32,
    program: u32,
    uniform_model_matrix: i32,
    uniform_view_matrix: i32,
    uniform_projection_matrix: i32,
    uniform_alpha_ref: i32,
    components: VertexComponents,
}

pub(super) const ATTRIBUTES: [(VertexComponents, &std::ffi::CStr, i32); 6] = [
    (VertexComponents::POSITION, c"position", 3),
    (VertexComponents::TEXCOORD, c"texcoord", 2),
    (VertexComponents::TEXCOORD2, c"texcoord2", 2),
    (VertexComponents::DIFFUSE_ARGB, c"diffuse", 4),
    (VertexComponents::NORMAL, c"normal", 3),
    (VertexComponents::TANGENT, c"tangent", 3),
];

impl Shader for VitaGLShader {
    fn name(&self) -> &str {
        &self.name
    }
}

impl VitaGLShader {
    pub fn from_spec(spec: ProgramSpec) -> anyhow::Result<Self> {
        let desc = spec.desc();
        let (vert_src, frag_src): (&[u8], &[u8]) = match desc.vitagl {
            VitaGlProgramArtifacts::Cg { vert, frag } => (vert, frag),
            VitaGlProgramArtifacts::FallbackTextured => (
                include_bytes!("shaders/simple_triangle.vert"),
                include_bytes!("shaders/simple_triangle.frag"),
            ),
            VitaGlProgramArtifacts::Unsupported => {
                anyhow::bail!("program '{}' has no VitaGL Cg artifacts", desc.id);
            }
        };
        let components = if matches!(desc.vitagl, VitaGlProgramArtifacts::FallbackTextured) {
            VertexComponents::POSITION | VertexComponents::TEXCOORD
        } else {
            desc.vertex_components
        };
        Self::from_parts(desc.id, vert_src, frag_src, components)
    }

    fn from_parts(
        name: &str,
        vert_src: &[u8],
        frag_src: &[u8],
        components: VertexComponents,
    ) -> anyhow::Result<Self> {
        log::info!("loading shader {}", name);
        unsafe {
            use vitagl_sys::*;
            let vertex_shader = glCreateShader(GL_VERTEX_SHADER);
            let fragment_shader = glCreateShader(GL_FRAGMENT_SHADER);
            let program = glCreateProgram();
            let vert_src_c = CString::new(vert_src).unwrap();
            let frag_src_c = CString::new(frag_src).unwrap();
            let vsize = vert_src.len() as i32;
            let fsize = frag_src.len() as i32;

            glShaderSource(vertex_shader, 1, &vert_src_c.as_ptr(), &vsize);
            glCompileShader(vertex_shader);
            print_shader_log(vertex_shader);

            glShaderSource(fragment_shader, 1, &frag_src_c.as_ptr(), &fsize);
            glCompileShader(fragment_shader);
            print_shader_log(fragment_shader);

            glAttachShader(program, vertex_shader);
            glAttachShader(program, fragment_shader);

            for (slot, (component, name, _)) in ATTRIBUTES.iter().enumerate() {
                if components.contains(*component) {
                    glBindAttribLocation(program, slot as u32, name.as_ptr());
                }
            }

            glLinkProgram(program);

            glUseProgram(program);
            glUniform1i(glGetUniformLocation(program, c"texSampler".as_ptr()), 0);
            if components.contains(VertexComponents::TEXCOORD2) {
                glUniform1i(glGetUniformLocation(program, c"texSampler2".as_ptr()), 1);
            }
            glUseProgram(0);

            let model_matrix = CString::new("modelMatrix").unwrap();
            let uniform_model_matrix = glGetUniformLocation(program, model_matrix.as_ptr());

            let view_matrix = CString::new("viewMatrix").unwrap();
            let uniform_view_matrix = glGetUniformLocation(program, view_matrix.as_ptr());

            let projection_matrix = CString::new("projectionMatrix").unwrap();
            let uniform_projection_matrix =
                glGetUniformLocation(program, projection_matrix.as_ptr());
            let uniform_alpha_ref = glGetUniformLocation(program, c"alphaRef".as_ptr());

            Ok(Self {
                name: name.to_owned(),
                vertex_shader,
                fragment_shader,
                program,
                uniform_model_matrix,
                uniform_projection_matrix,
                uniform_view_matrix,
                uniform_alpha_ref,
                components,
            })
        }
    }

    pub fn program(&self) -> u32 {
        self.program
    }

    pub fn uniform_model_matrix(&self) -> i32 {
        self.uniform_model_matrix
    }

    pub fn uniform_view_matrix(&self) -> i32 {
        self.uniform_view_matrix
    }

    pub fn uniform_projection_matrix(&self) -> i32 {
        self.uniform_projection_matrix
    }

    pub fn uniform_alpha_ref(&self) -> i32 {
        self.uniform_alpha_ref
    }

    pub fn components(&self) -> VertexComponents {
        self.components
    }
}

impl Drop for VitaGLShader {
    fn drop(&mut self) {
        unsafe {
            use vitagl_sys::*;
            glDeleteShader(self.vertex_shader);
            glDeleteShader(self.fragment_shader);
            glDeleteProgram(self.program);
        }
    }
}

fn print_shader_log(shader: u32) {
    unsafe {
        use vitagl_sys::*;
        let mut log_length = 0;
        glGetShaderiv(shader, GL_INFO_LOG_LENGTH, &mut log_length);
        let mut log = vec![0u8; log_length as usize];
        glGetShaderInfoLog(
            shader,
            log_length,
            std::ptr::null_mut(),
            log.as_mut_ptr() as *mut _,
        );
        log::error!("shader log: {}", std::str::from_utf8(&log).unwrap());
    }
}
