//! Minimal, zero-dependency SPIR-V uniform block layout inspector for
//! test-time verification of Rust `#[repr(C)]` UBO structs against compiled
//! `.spv` shaders.

use std::collections::HashMap;

const SPIRV_MAGIC: u32 = 0x0723_0203;

const OP_NAME: u16 = 5;
const OP_MEMBER_NAME: u16 = 6;
const OP_TYPE_ARRAY: u16 = 28;
const OP_TYPE_STRUCT: u16 = 30;
const OP_TYPE_POINTER: u16 = 32;
const OP_VARIABLE: u16 = 59;
const OP_DECORATE: u16 = 71;
const OP_MEMBER_DECORATE: u16 = 72;

const STORAGE_CLASS_UNIFORM: u32 = 2;

const DECORATION_ROW_MAJOR: u32 = 4;
const DECORATION_COL_MAJOR: u32 = 5;
const DECORATION_ARRAY_STRIDE: u32 = 6;
const DECORATION_MATRIX_STRIDE: u32 = 7;
const DECORATION_BINDING: u32 = 33;
const DECORATION_DESCRIPTOR_SET: u32 = 34;
const DECORATION_OFFSET: u32 = 35;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UboMemberLayout {
    pub index: u32,
    pub name: Option<String>,
    pub offset: u32,
    pub array_stride: Option<u32>,
    pub matrix_stride: Option<u32>,
    pub row_major: bool,
    pub col_major: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniformBlockLayout {
    pub set: u32,
    pub binding: u32,
    pub name: Option<String>,
    pub members: Vec<UboMemberLayout>,
}

impl UniformBlockLayout {
    pub fn member(&self, name: &str) -> Option<&UboMemberLayout> {
        self.members
            .iter()
            .find(|m| m.name.as_deref() == Some(name))
    }
}

/// Inspect all `Uniform`-storage-class interface blocks in a compiled SPIR-V
/// binary, returning their descriptor set/binding and member offsets/strides.
pub fn inspect_uniform_blocks(spv_bytes: &[u8]) -> Result<Vec<UniformBlockLayout>, String> {
    if spv_bytes.len() < 20 || spv_bytes.len() % 4 != 0 {
        return Err(format!("invalid SPIR-V byte length: {}", spv_bytes.len()));
    }
    let words: Vec<u32> = spv_bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();
    if words[0] != SPIRV_MAGIC {
        return Err(format!("invalid SPIR-V magic: 0x{:08x}", words[0]));
    }

    let mut names: HashMap<u32, String> = HashMap::new();
    let mut member_names: HashMap<(u32, u32), String> = HashMap::new();
    let mut struct_member_types: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut array_types: HashMap<u32, u32> = HashMap::new();
    let mut pointer_targets: HashMap<u32, (u32, u32)> = HashMap::new();
    let mut uniform_vars: Vec<(u32, u32)> = Vec::new();
    let mut descriptor_sets: HashMap<u32, u32> = HashMap::new();
    let mut bindings: HashMap<u32, u32> = HashMap::new();
    let mut array_strides: HashMap<u32, u32> = HashMap::new();
    let mut member_offsets: HashMap<(u32, u32), u32> = HashMap::new();
    let mut member_matrix_strides: HashMap<(u32, u32), u32> = HashMap::new();
    let mut member_row_major: HashMap<(u32, u32), bool> = HashMap::new();
    let mut member_col_major: HashMap<(u32, u32), bool> = HashMap::new();

    let mut pc = 5;
    while pc < words.len() {
        let header = words[pc];
        let word_count = (header >> 16) as usize;
        let opcode = (header & 0xffff) as u16;
        if word_count == 0 || pc + word_count > words.len() {
            return Err(format!("truncated SPIR-V instruction at word {pc}"));
        }
        let operands = &words[pc + 1..pc + word_count];
        match opcode {
            OP_NAME if operands.len() >= 2 => {
                names.insert(operands[0], decode_string(&operands[1..]));
            }
            OP_MEMBER_NAME if operands.len() >= 3 => {
                member_names.insert((operands[0], operands[1]), decode_string(&operands[2..]));
            }
            OP_TYPE_ARRAY if operands.len() >= 2 => {
                array_types.insert(operands[0], operands[1]);
            }
            OP_TYPE_STRUCT if !operands.is_empty() => {
                struct_member_types.insert(operands[0], operands[1..].to_vec());
            }
            OP_TYPE_POINTER if operands.len() >= 3 => {
                pointer_targets.insert(operands[0], (operands[1], operands[2]));
            }
            OP_VARIABLE if operands.len() >= 3 && operands[2] == STORAGE_CLASS_UNIFORM => {
                uniform_vars.push((operands[1], operands[0]));
            }
            OP_DECORATE if operands.len() >= 3 => match operands[1] {
                DECORATION_DESCRIPTOR_SET => {
                    descriptor_sets.insert(operands[0], operands[2]);
                }
                DECORATION_BINDING => {
                    bindings.insert(operands[0], operands[2]);
                }
                DECORATION_ARRAY_STRIDE => {
                    array_strides.insert(operands[0], operands[2]);
                }
                _ => {}
            },
            OP_MEMBER_DECORATE if operands.len() >= 3 => match operands[2] {
                DECORATION_OFFSET if operands.len() >= 4 => {
                    member_offsets.insert((operands[0], operands[1]), operands[3]);
                }
                DECORATION_MATRIX_STRIDE if operands.len() >= 4 => {
                    member_matrix_strides.insert((operands[0], operands[1]), operands[3]);
                }
                DECORATION_ROW_MAJOR => {
                    member_row_major.insert((operands[0], operands[1]), true);
                }
                DECORATION_COL_MAJOR => {
                    member_col_major.insert((operands[0], operands[1]), true);
                }
                _ => {}
            },
            _ => {}
        }
        pc += word_count;
    }

    let mut blocks = Vec::new();
    for (var_id, ptr_type_id) in uniform_vars {
        let Some(&(storage_class, struct_type_id)) = pointer_targets.get(&ptr_type_id) else {
            continue;
        };
        if storage_class != STORAGE_CLASS_UNIFORM {
            continue;
        }
        let Some(member_types) = struct_member_types.get(&struct_type_id) else {
            continue;
        };
        let (Some(&set), Some(&binding)) = (descriptor_sets.get(&var_id), bindings.get(&var_id))
        else {
            continue;
        };
        let mut members = Vec::with_capacity(member_types.len());
        for (idx, &member_type_id) in member_types.iter().enumerate() {
            let index = idx as u32;
            let key = (struct_type_id, index);
            let offset = member_offsets.get(&key).copied().unwrap_or(0);
            let array_stride = array_types
                .contains_key(&member_type_id)
                .then(|| array_strides.get(&member_type_id).copied())
                .flatten();
            members.push(UboMemberLayout {
                index,
                name: member_names.get(&key).cloned(),
                offset,
                array_stride,
                matrix_stride: member_matrix_strides.get(&key).copied(),
                row_major: member_row_major.get(&key).copied().unwrap_or(false),
                col_major: member_col_major.get(&key).copied().unwrap_or(false),
            });
        }
        blocks.push(UniformBlockLayout {
            set,
            binding,
            name: names.get(&struct_type_id).cloned(),
            members,
        });
    }
    blocks.sort_by_key(|b| (b.set, b.binding));
    Ok(blocks)
}

fn decode_string(words: &[u32]) -> String {
    let mut bytes = Vec::with_capacity(words.len() * 4);
    for &word in words {
        for b in word.to_le_bytes() {
            if b == 0 {
                return String::from_utf8_lossy(&bytes).into_owned();
            }
            bytes.push(b);
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
