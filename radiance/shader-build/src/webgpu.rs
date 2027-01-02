//! Lower Vulkan-only descriptor ABI constructs for WebGPU. Shader math is
//! unchanged. Fixed sampler arrays are split into scalar texture/sampler
//! bindings; specialization constants become uniform lanes so compound
//! expressions need no unsupported SPIR-V SpecConstantOp.
use regex::Regex;

pub(crate) fn lower(source: &str) -> String {
    let specs = Regex::new(
        r"layout\s*\(\s*constant_id\s*=\s*(\d+)\s*\)\s*const\s+(\w+)\s+(\w+)\s*=\s*([^;]+);",
    )
    .unwrap();
    let mut defines = vec![];
    let mut source = specs
        .replace_all(source, |m: &regex::Captures| {
            let id: u32 = m[1].parse().unwrap();
            assert!(
                id < 16,
                "WebGPU specialization ID {id} does not fit uniform"
            );
            let lane = format!("webSpec.values[{}][{}]", id / 4, id % 4);
            let value = match &m[2] {
                "bool" => format!("({lane} != 0u)"),
                "float" => format!("uintBitsToFloat({lane})"),
                "int" => format!("int({lane})"),
                "uint" => lane,
                _ => panic!("Unsupported specialization type {}", &m[2]),
            };
            defines.push(format!("#define {} {value}", &m[3]));
            "".to_owned()
        })
        .into_owned();
    if !defines.is_empty() {
        let mut pos = source.find('\n').map(|i| i + 1).unwrap_or(0);
        while source[pos..].starts_with("#extension") {
            pos = source[pos..]
                .find('\n')
                .map(|i| pos + i + 1)
                .unwrap_or(source.len());
        }
        source.insert_str(pos,&format!("layout(set=3,binding=1) uniform WebSpecializations {{ uvec4 values[4]; }} webSpec;\n{}\n",defines.join("\n")));
    }
    let samplers=Regex::new(r"layout\s*\(\s*set\s*=\s*(\d+)\s*,\s*binding\s*=\s*(\d+)\s*\)\s*uniform\s+(sampler\w+)\s+(\w+)(?:\s*\[\s*(\d+)\s*\])?\s*;").unwrap();
    let mut replacements = vec![];
    source=samplers.replace_all(&source,|m:&regex::Captures| {
        let group=&m[1];let binding:u32=m[2].parse().unwrap();let kind=&m[3];let name=&m[4];let count=m.get(5).map(|n|n.as_str().parse::<u32>().unwrap()).unwrap_or(1);
        let texture_kind=kind.replace("sampler","texture").replace("Shadow","");let sampler_kind=if kind.ends_with("Shadow"){"samplerShadow"}else{"sampler"};
        let mut fields=String::new();for i in 0..count {
            let suffix=if m.get(5).is_some(){format!("_{i}")}else{String::new()};
            let tex=format!("{name}{suffix}_tex");let sampler=format!("{name}{suffix}_samp");
            fields+=&format!("layout(set={group},binding={}) uniform {texture_kind} {tex};\nlayout(set={group},binding={}) uniform {sampler_kind} {sampler};\n",binding+i,16+binding+i);
            let pattern=if m.get(5).is_some(){format!(r"\b{name}\s*\[\s*{i}\s*\]")}else{format!(r"\b{name}\b")};
            replacements.push((Regex::new(&pattern).unwrap(),format!("{kind}({tex},{sampler})")));
        }fields
    }).into_owned();
    for (name, expression) in replacements {
        source = name.replace_all(&source, expression).into_owned();
    }
    // Fullscreen push constants become one small per-material uniform on WebGPU.
    Regex::new(r"layout\s*\(\s*push_constant\s*\)")
        .unwrap()
        .replace_all(&source, "layout(set=3,binding=2)")
        .into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn splits_fixed_samplers_and_specialization_without_changing_equation() {
        let input = "#version 450\nlayout(constant_id = 0) const bool ALPHA_TEST = true;\nlayout(set = 2, binding = 0) uniform sampler2D tex[2];\nvoid main(){if(ALPHA_TEST) texture(tex [ 1 ], vec2(0));}";
        let lowered = super::lower(input);
        assert!(lowered.contains("binding=17) uniform sampler tex_1_samp"));
        assert!(lowered.contains("texture(sampler2D(tex_1_tex,tex_1_samp), vec2(0))"));
        assert!(!lowered.contains("constant_id"));
    }
}
