use std::ffi::CString;

use crate::rendering::{
    ProgramDesc, ProgramSpec, ProgramSupport, Shader, VertexComponents, VitaGlProgramArtifacts,
};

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
    pub(super) fn program_support(desc: &ProgramDesc) -> ProgramSupport {
        Self::resolve(desc).map_or(ProgramSupport::Unsupported, |(support, ..)| support)
    }

    fn resolve(
        desc: &ProgramDesc,
    ) -> Option<(
        ProgramSupport,
        &'static [u8],
        &'static [u8],
        VertexComponents,
    )> {
        match desc.vitagl {
            VitaGlProgramArtifacts::Cg { vert, frag } => {
                Some((ProgramSupport::Native, vert, frag, desc.vertex_components))
            }
            VitaGlProgramArtifacts::FallbackTextured => Some((
                ProgramSupport::TexturedFallback,
                include_bytes!("shaders/simple_triangle.vert"),
                include_bytes!("shaders/simple_triangle.frag"),
                VertexComponents::POSITION | VertexComponents::TEXCOORD,
            )),
            VitaGlProgramArtifacts::Unsupported => None,
        }
    }

    pub fn from_spec(spec: ProgramSpec) -> anyhow::Result<Self> {
        let desc = spec.desc();
        let Some((_, vert_src, frag_src, components)) = Self::resolve(desc) else {
            anyhow::bail!("program '{}' has no VitaGL Cg artifacts", desc.id);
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
        let vert_src_c = CString::new(vert_src)?;
        let frag_src_c = CString::new(frag_src)?;
        let vsize = i32::try_from(vert_src.len())?;
        let fsize = i32::try_from(frag_src.len())?;
        unsafe {
            use vitagl_sys::*;
            let mut shader = Self {
                name: name.to_owned(),
                vertex_shader: glCreateShader(GL_VERTEX_SHADER),
                fragment_shader: glCreateShader(GL_FRAGMENT_SHADER),
                program: glCreateProgram(),
                uniform_model_matrix: -1,
                uniform_projection_matrix: -1,
                uniform_view_matrix: -1,
                uniform_alpha_ref: -1,
                components,
            };
            anyhow::ensure!(
                shader.vertex_shader != 0 && shader.fragment_shader != 0 && shader.program != 0,
                "VitaGL failed to allocate shader objects"
            );

            let vertex_shader = shader.vertex_shader;
            let fragment_shader = shader.fragment_shader;
            let program = shader.program;
            for (stage, handle, source, size) in [
                ("vertex", vertex_shader, &vert_src_c, vsize),
                ("fragment", fragment_shader, &frag_src_c, fsize),
            ] {
                glShaderSource(handle, 1, &source.as_ptr(), &size);
                glCompileShader(handle);
                let mut compiled = 0;
                glGetShaderiv(handle, GL_COMPILE_STATUS, &mut compiled);
                anyhow::ensure!(
                    compiled != 0,
                    "{stage} shader compilation failed: {}",
                    shader_log(handle)
                );
                glAttachShader(program, handle);
            }

            for (slot, (component, name, _)) in ATTRIBUTES.iter().enumerate() {
                if components.contains(*component) {
                    glBindAttribLocation(program, slot as u32, name.as_ptr());
                }
            }

            glLinkProgram(program);
            let mut linked = 0;
            glGetProgramiv(program, GL_LINK_STATUS, &mut linked);
            anyhow::ensure!(linked != 0, "VitaGL program link failed");

            glUseProgram(program);
            glUniform1i(glGetUniformLocation(program, c"texSampler".as_ptr()), 0);
            if components.contains(VertexComponents::TEXCOORD2) {
                glUniform1i(glGetUniformLocation(program, c"texSampler2".as_ptr()), 1);
            }
            glUseProgram(0);

            shader.uniform_model_matrix = glGetUniformLocation(program, c"modelMatrix".as_ptr());
            shader.uniform_view_matrix = glGetUniformLocation(program, c"viewMatrix".as_ptr());
            shader.uniform_projection_matrix =
                glGetUniformLocation(program, c"projectionMatrix".as_ptr());
            shader.uniform_alpha_ref = glGetUniformLocation(program, c"alphaRef".as_ptr());
            Ok(shader)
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
            if self.program != 0 {
                glDeleteProgram(self.program);
            }
            for shader in [self.vertex_shader, self.fragment_shader] {
                if shader != 0 {
                    glDeleteShader(shader);
                }
            }
        }
    }
}

fn shader_log(shader: u32) -> String {
    unsafe {
        use vitagl_sys::*;
        let mut log_length = 0;
        glGetShaderiv(shader, GL_INFO_LOG_LENGTH, &mut log_length);
        if log_length <= 0 {
            return "no compiler log available".to_owned();
        }
        let mut log = vec![0u8; log_length as usize];
        glGetShaderInfoLog(
            shader,
            log_length,
            std::ptr::null_mut(),
            log.as_mut_ptr() as *mut _,
        );
        String::from_utf8_lossy(&log)
            .trim_end_matches('\0')
            .to_owned()
    }
}
