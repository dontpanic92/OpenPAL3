use std::ffi::{CStr, CString};

use crate::rendering::{
    BlendMode, DepthMode, MaterialParams, ProgramDesc, ProgramSpec, ProgramSupport, Shader,
    VertexComponents, VitaGlProgramArtifacts,
};
use crate::{
    math::{Mat44, Vec3},
    scene::{FogFalloff, SceneLightShading, SceneLighting},
};
use vitagl_sys::*;

pub struct VitaGLShader {
    name: String,
    vertex_shader: u32,
    fragment_shader: u32,
    program: u32,
    uniform_model_matrix: i32,
    uniform_view_matrix: i32,
    uniform_projection_matrix: i32,
    uniform_alpha_ref: i32,
    draw_uniforms: DrawUniforms,
    components: VertexComponents,
}

struct DrawUniforms {
    uv_transform: i32,
    uv_cross: i32,
    material_tint: i32,
    vertex_tint: i32,
    material_params: i32,
    material_surface: i32,
    fragment_surface: i32,
    scene_ambient: i32,
    fog_color: i32,
    fog_params: i32,
    custom_fog_color: i32,
    custom_fog_params: i32,
    custom_fog_fragment_params: i32,
    draw_params: i32,
    fragment_draw_params: i32,
    material_diffuse: i32,
    material_emissive: i32,
    local_light: [[i32; 4]; 2],
}

impl DrawUniforms {
    const UNBOUND: Self = Self {
        uv_transform: -1,
        uv_cross: -1,
        material_tint: -1,
        vertex_tint: -1,
        material_params: -1,
        material_surface: -1,
        fragment_surface: -1,
        scene_ambient: -1,
        fog_color: -1,
        fog_params: -1,
        custom_fog_color: -1,
        custom_fog_params: -1,
        custom_fog_fragment_params: -1,
        draw_params: -1,
        fragment_draw_params: -1,
        material_diffuse: -1,
        material_emissive: -1,
        local_light: [[-1; 4]; 2],
    };

    fn new(program: u32) -> Self {
        let location =
            |name: &std::ffi::CStr| unsafe { glGetUniformLocation(program, name.as_ptr()) };
        Self {
            uv_transform: location(c"uvTransform"),
            uv_cross: location(c"uvCross"),
            material_tint: location(c"materialTint"),
            vertex_tint: location(c"vertexTint"),
            material_params: location(c"materialParams"),
            material_surface: location(c"materialSurface"),
            fragment_surface: location(c"fragmentSurface"),
            scene_ambient: location(c"sceneAmbient"),
            fog_color: location(c"fogColor"),
            fog_params: location(c"fogParams"),
            custom_fog_color: location(c"customFogColor"),
            custom_fog_params: location(c"customFogParams"),
            custom_fog_fragment_params: location(c"customFogFragmentParams"),
            draw_params: location(c"drawParams"),
            fragment_draw_params: location(c"fragmentDrawParams"),
            material_diffuse: location(c"materialDiffuse"),
            material_emissive: location(c"materialEmissive"),
            local_light: [
                [
                    c"localLightPos0",
                    c"lightDiffuse0",
                    c"lightAmbient0",
                    c"lightAttenuation0",
                ],
                [
                    c"localLightPos1",
                    c"lightDiffuse1",
                    c"lightAmbient1",
                    c"lightAttenuation1",
                ],
            ]
            .map(|fields| fields.map(location)),
        }
    }

    fn bind(
        &self,
        params: &MaterialParams,
        blend: BlendMode,
        depth: DepthMode,
        lighting: &SceneLighting,
        model: &Mat44,
        instance_lights: Option<[Option<SceneLightShading>; 2]>,
    ) {
        let set = |location, value: [f32; 4]| {
            if has_uniform(location) {
                unsafe { glUniform4fv(location, 1, value.as_ptr()) };
            }
        };
        let [sx, sy] = params.uv_scale;
        let [ox, oy] = params.uv_offset;
        set(self.uv_transform, [sx, sy, ox, oy]);
        let [vu, uv] = params.uv_cross;
        set(self.uv_cross, [vu, uv, 0.0, 0.0]);
        set(self.material_tint, params.tint);
        set(self.vertex_tint, params.tint);
        set(
            self.material_params,
            [
                params.alpha_ref,
                params.intensity,
                params.ambient[2],
                u8::from(
                    blend == BlendMode::AlphaTest
                        || (blend == BlendMode::AlphaBlend
                            && depth == DepthMode::TestWriteLessEqual),
                ) as f32,
            ],
        );
        set(self.material_surface, params.ambient);
        set(self.fragment_surface, params.ambient);
        let [r, g, b] = params.ambient_override.unwrap_or(lighting.ambient);
        set(self.scene_ambient, [r, g, b, 0.]);
        set(self.custom_fog_color, lighting.custom_fog_color);
        let custom_fog = if params.fog_exempt {
            [0.; 4]
        } else {
            lighting.custom_fog_params
        };
        set(self.custom_fog_params, custom_fog);
        set(self.custom_fog_fragment_params, custom_fog);
        let draw_params = [
            f32::from(u8::from(blend == BlendMode::AlphaBlend)),
            params.custom_opacity.unwrap_or(-1.),
            f32::from(u8::from(params.uses_vertex_color)),
            0.,
        ];
        set(self.draw_params, draw_params);
        set(self.fragment_draw_params, draw_params);
        set(self.material_diffuse, params.custom_diffuse);
        let [r, g, b, scale] = params.emissive;
        set(
            self.material_emissive,
            [
                r,
                g,
                b,
                if instance_lights.is_some() {
                    lighting.emissive_scale
                } else {
                    scale
                },
            ],
        );
        if has_uniform(self.local_light[0][0]) {
            let inverse = Mat44::inversed(model);
            for (i, [position, diffuse, ambient, attenuation]) in
                self.local_light.into_iter().enumerate()
            {
                let [pos, color, amb, att] = match instance_lights {
                    Some(lights) => lights[i].map_or([[0.; 4]; 4], |light| {
                        let [r, g, b] = light.diffuse;
                        let [ar, ag, ab] = light.ambient;
                        let [c, l, q] = light.attenuation;
                        [
                            [light.position.x, light.position.y, light.position.z, 1.],
                            [r, g, b, 0.],
                            [ar, ag, ab, 0.],
                            [c, l, q, 0.],
                        ]
                    }),
                    None => [
                        params.light_positions[i],
                        params.light_colors[i],
                        params.light_ambient[i],
                        params.light_attenuation[i],
                    ],
                };
                let [x, y, z, w] = pos;
                let local = if w != 0. {
                    Vec3::crossed_mat(&Vec3::new(x, y, z), &inverse)
                } else {
                    Vec3::new(0., 0., 0.)
                };
                set(position, [local.x, local.y, local.z, w]);
                set(diffuse, color);
                set(ambient, amb);
                set(attenuation, att);
            }
        }
        if let Some(fog) = lighting.fog.filter(|_| !params.fog_exempt) {
            let [r, g, b] = fog.color;
            set(self.fog_color, [r, g, b, 0.]);
            let fog_params = match fog.falloff {
                FogFalloff::Linear { start, end } => [1., start, end, 0.],
                FogFalloff::Exponential { density } => [2., density, 1., 0.],
                FogFalloff::ExponentialSquared { density } => [2., density, 2., 0.],
            };
            set(self.fog_params, fog_params);
        } else {
            set(self.fog_params, [0.; 4]);
        }
    }
}

const MATERIAL_SAMPLERS: [&std::ffi::CStr; 3] = [c"texSampler", c"texSampler2", c"texSampler3"];
pub(super) const MATERIAL_TEXTURE_UNITS: usize = MATERIAL_SAMPLERS.len();

pub(super) fn has_uniform(location: i32) -> bool {
    // VitaGL encodes locations as negated pointer values, not signed indices.
    location != -1 && location != 0
}

pub(super) const fn cg_source(source: &'static str) -> &'static CStr {
    match CStr::from_bytes_with_nul(source.as_bytes()) {
        Ok(source) => source,
        Err(_) => panic!("invalid built-in Cg source"),
    }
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
        Self::from_cg(
            name,
            &CString::new(vert_src)?,
            &CString::new(frag_src)?,
            components,
        )
    }

    pub(super) fn from_cg(
        name: &str,
        vert: &CStr,
        frag: &CStr,
        components: VertexComponents,
    ) -> anyhow::Result<Self> {
        log::info!("loading shader {}", name);
        let vsize = i32::try_from(vert.to_bytes().len())?;
        let fsize = i32::try_from(frag.to_bytes().len())?;
        unsafe {
            let mut shader = Self {
                name: name.to_owned(),
                vertex_shader: glCreateShader(GL_VERTEX_SHADER),
                fragment_shader: glCreateShader(GL_FRAGMENT_SHADER),
                program: glCreateProgram(),
                uniform_model_matrix: -1,
                uniform_projection_matrix: -1,
                uniform_view_matrix: -1,
                uniform_alpha_ref: -1,
                draw_uniforms: DrawUniforms::UNBOUND,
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
                ("vertex", vertex_shader, vert, vsize),
                ("fragment", fragment_shader, frag, fsize),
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
            for (unit, name) in MATERIAL_SAMPLERS.iter().enumerate() {
                let location = glGetUniformLocation(program, name.as_ptr());
                if has_uniform(location) {
                    glUniform1i(location, unit as i32);
                }
            }
            glUseProgram(0);

            shader.uniform_model_matrix = glGetUniformLocation(program, c"modelMatrix".as_ptr());
            shader.uniform_view_matrix = glGetUniformLocation(program, c"viewMatrix".as_ptr());
            shader.uniform_projection_matrix =
                glGetUniformLocation(program, c"projectionMatrix".as_ptr());
            shader.uniform_alpha_ref = glGetUniformLocation(program, c"alphaRef".as_ptr());
            shader.draw_uniforms = DrawUniforms::new(program);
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

    pub(super) fn bind_material(
        &self,
        params: &MaterialParams,
        blend: BlendMode,
        depth: DepthMode,
        lighting: &SceneLighting,
        model: &Mat44,
        instance_lights: Option<[Option<SceneLightShading>; 2]>,
    ) {
        self.draw_uniforms
            .bind(params, blend, depth, lighting, model, instance_lights);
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
