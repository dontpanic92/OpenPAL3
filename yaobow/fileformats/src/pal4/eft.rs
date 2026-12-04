//! Ordered effect-definition trees from PAL4's `Effect.cpk`.

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use crate::utils::{Pal4Node, Pal4NodeProperty, Pal4NodePropertyValue, SizedString};

#[derive(Debug, Serialize)]
pub struct EftFile {
    pub root: Pal4Node,
}

impl EftFile {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let mut reader = Reader { bytes, offset: 0 };
        let header = [reader.u32()?, reader.u32()?];
        ensure!(
            header == [1, 1],
            "unsupported PAL4 effect header {header:?}"
        );
        let root = reader
            .node(0)
            .with_context(|| format!("effect tree at {:#x}", reader.offset))?;
        ensure!(
            reader.offset == bytes.len(),
            "trailing PAL4 effect bytes at {:#x}",
            reader.offset
        );
        Ok(Self { root })
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(length)
            .context("effect offset overflow")?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .with_context(|| format!("truncated PAL4 effect at {:#x}", self.offset))?;
        self.offset = end;
        Ok(bytes)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn count(&mut self, minimum_size: usize) -> Result<u32> {
        let count = self.u32()?;
        ensure!(
            count as usize <= (self.bytes.len() - self.offset) / minimum_size,
            "impossible PAL4 effect count {count} at {:#x}",
            self.offset - 4
        );
        Ok(count)
    }

    fn string(&mut self) -> Result<SizedString> {
        let length = self.u32()? as usize;
        Ok(SizedString::from_bytes(self.take(length)?.to_vec()))
    }

    fn node(&mut self, depth: usize) -> Result<Pal4Node> {
        ensure!(
            depth < 64,
            "PAL4 effect tree too deep at {:#x}",
            self.offset
        );
        let name = self.string()?;
        let property_count = self.count(12)?;
        let mut properties = Vec::new();
        for _ in 0..property_count {
            let tag = self.u32()?;
            let name = self.string()?;
            properties.push(match tag {
                1 => Pal4NodeProperty::Int(Pal4NodePropertyValue {
                    name,
                    value: self.u32()? as i32,
                }),
                2 => Pal4NodeProperty::Float(Pal4NodePropertyValue {
                    name,
                    value: f32::from_bits(self.u32()?),
                }),
                3 => Pal4NodeProperty::String(Pal4NodePropertyValue {
                    name,
                    value: self.string()?,
                }),
                _ => bail!(
                    "unsupported PAL4 effect property tag {tag} at {:#x}",
                    self.offset
                ),
            });
        }
        let children_count = self.count(12)?;
        let mut children = Vec::new();
        for _ in 0..children_count {
            children.push(Box::new(self.node(depth + 1)?));
        }
        Ok(Pal4Node {
            name,
            property_count,
            properties,
            children_count,
            children,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use binrw::BinWrite;

    use super::*;

    fn node(name: &str, properties: Vec<Pal4NodeProperty>, children: Vec<Pal4Node>) -> Pal4Node {
        Pal4Node {
            name: name.into(),
            property_count: properties.len() as u32,
            properties,
            children_count: children.len() as u32,
            children: children.into_iter().map(Box::new).collect(),
        }
    }

    fn integer(name: &str, value: i32) -> Pal4NodeProperty {
        Pal4NodeProperty::Int(Pal4NodePropertyValue {
            name: name.into(),
            value,
        })
    }

    fn encode(nodes: &[Pal4Node]) -> Vec<u8> {
        fn write_node(node: &Pal4Node, writer: &mut Cursor<Vec<u8>>) {
            node.name.write(writer).unwrap();
            writer
                .write_all(&node.property_count.to_le_bytes())
                .unwrap();
            for property in &node.properties {
                let tag: u32 = match property {
                    Pal4NodeProperty::Int(_) => 1,
                    Pal4NodeProperty::Float(_) => 2,
                    Pal4NodeProperty::String(_) => 3,
                };
                writer.write_all(&tag.to_le_bytes()).unwrap();
                match property {
                    Pal4NodeProperty::Int(value) => value.write(writer).unwrap(),
                    Pal4NodeProperty::Float(value) => value.write(writer).unwrap(),
                    Pal4NodeProperty::String(value) => value.write(writer).unwrap(),
                }
            }
            writer
                .write_all(&node.children_count.to_le_bytes())
                .unwrap();
            for child in &node.children {
                write_node(child, writer);
            }
        }
        let mut writer = Cursor::new(Vec::new());
        writer.write_all(&1u32.to_le_bytes()).unwrap();
        writer.write_all(&1u32.to_le_bytes()).unwrap();
        for node in nodes {
            write_node(node, &mut writer);
        }
        writer.into_inner()
    }

    #[test]
    fn effect_trees_preserve_nested_effects_duplicate_records_and_encoded_strings() {
        let text = SizedString::from_bytes(vec![0xd6, 0xd0, 0xce, 0xc4]);
        let encoded = encode(&[node(
            "Effect",
            vec![
                integer("Count", -1),
                Pal4NodeProperty::Float(Pal4NodePropertyValue {
                    name: "Duration".into(),
                    value: 1.25,
                }),
                Pal4NodeProperty::String(Pal4NodePropertyValue {
                    name: "Texture".into(),
                    value: text.clone(),
                }),
                integer("Count", 7),
            ],
            vec![
                node(
                    "TaskList",
                    vec![],
                    vec![
                        node("TASK", vec![integer("TaskId", 1)], vec![]),
                        node("TASK", vec![integer("TaskId", 0)], vec![]),
                        node("TASK", vec![integer("TaskId", 1)], vec![]),
                    ],
                ),
                node("Effect", vec![], vec![]),
            ],
        )]);
        let parsed = EftFile::read(&encoded).unwrap();
        let effect = &parsed.root;
        assert_eq!(effect.children[1].name, "Effect");
        assert_eq!(effect.properties[0].i32(), Some(-1));
        assert_eq!(effect.properties[1].f32(), Some(1.25));
        assert_eq!(effect.properties[3].i32(), Some(7));
        let Pal4NodeProperty::String(property) = &effect.properties[2] else {
            panic!("expected encoded string");
        };
        assert_eq!(property.value.data(), text.data());
        let tasks = &effect.get_child_by_name("TaskList").unwrap().children;
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.get_property_by_name("TaskId").unwrap().i32().unwrap())
                .collect::<Vec<_>>(),
            [1, 0, 1]
        );
        assert_eq!(encode(std::slice::from_ref(&parsed.root)), encoded);
    }

    #[test]
    fn malformed_effects_reject_truncation_trailing_data_tags_counts_and_excessive_depth() {
        let valid = encode(&[node("Effect", vec![integer("Mode", 1)], vec![])]);
        EftFile::read(&valid).unwrap();
        for end in 0..valid.len() {
            assert!(EftFile::read(&valid[..end]).is_err(), "prefix {end}");
        }
        let mut invalid = valid.clone();
        invalid.push(0);
        assert!(EftFile::read(&invalid).is_err());
        assert!(
            EftFile::read(&encode(&[
                node("Effect", vec![], vec![]),
                node("Effect", vec![], vec![])
            ]))
            .is_err()
        );
        for (offset, value) in [
            (0, 2),
            (4, 2),
            (4, u32::MAX),
            (8, u32::MAX),
            (18, u32::MAX),
            (22, 4),
            (valid.len() - 4, u32::MAX),
        ] {
            let mut invalid = valid.clone();
            invalid[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(EftFile::read(&invalid).is_err(), "offset {offset}");
        }
        let mut deep = node("", vec![], vec![]);
        for _ in 0..64 {
            deep = node("", vec![], vec![deep]);
        }
        assert!(EftFile::read(&encode(&[deep])).is_err());
    }

    #[test]
    #[ignore = "requires extracted original Effect/script assets; set PAL4_ASSET_ROOT"]
    fn original_effect_corpus_and_h168_keep_complete_object_task_bindings() {
        let directory = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata")
            .join("effect")
            .join("Effect")
            .join("script");
        let mut parsed = 0;
        let mut h168 = None;
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("eft"))
            {
                continue;
            }
            let effect = EftFile::read(&std::fs::read(&path).unwrap())
                .unwrap_or_else(|error| panic!("{}: {error:#}", path.display()));
            assert_eq!(effect.root.name, "Effect");
            if path.file_stem().unwrap().eq_ignore_ascii_case("H_168") {
                h168 = Some(effect);
            }
            parsed += 1;
        }
        assert!(parsed > 0);
        let h168 = h168.unwrap();
        let effect = &h168.root;
        let ids = &effect.get_child_by_name("ObjectList").unwrap().children;
        assert_eq!(ids.len(), 2);
        for (id, label) in ids.iter().zip(["tdt", "tdt2"]) {
            assert_eq!(
                id.get_property_by_name("ObjectId")
                    .unwrap()
                    .string()
                    .unwrap(),
                label
            );
        }
        let tasks = &effect.get_child_by_name("TaskList").unwrap().children;
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.get_property_by_name("TaskId").unwrap().i32().unwrap())
                .collect::<Vec<_>>(),
            [0, 0, 0, 0, 1, 1]
        );
        let parameters = &effect.get_child_by_name("TaskParamList").unwrap().children;
        assert_eq!(parameters.len(), tasks.len());
        assert_eq!(
            parameters
                .iter()
                .map(|node| node.name.to_string().unwrap())
                .collect::<Vec<_>>(),
            [
                "ShowobjTask",
                "RotateTask",
                "ChangeColorTask",
                "RumpShahdowTask",
                "ShowobjTask",
                "ChangeColorTask"
            ]
        );
        let objects = &effect.get_child_by_name("OxnList").unwrap().children;
        assert_eq!(objects.len(), 3);
        assert_eq!(objects[0].name, "ClumpObject");
        assert_eq!(objects[1].name, "StripObject");
        assert_eq!(objects[2].name, "StripObject");
    }
}
