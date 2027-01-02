use anyhow::ensure;
use byteorder::{LittleEndian, ReadBytesExt};

pub struct NavNode {
    pub position: [f32; 3],
    pub links: Vec<(usize, f32)>,
}

pub struct NavGraph {
    pub nodes: Vec<NavNode>,
}

impl NavGraph {
    pub fn read(mut bytes: &[u8]) -> anyhow::Result<Self> {
        let count = bytes.read_u32::<LittleEndian>()? as usize;
        ensure!(
            bytes.len() >= 28 && count <= (bytes.len() - 28) / 20,
            "invalid NAV node count"
        );
        let mut nodes = Vec::with_capacity(count);
        for _ in 0..count {
            let mut position = [0.; 3];
            bytes.read_f32_into::<LittleEndian>(&mut position)?;
            let radius = bytes.read_f32::<LittleEndian>()?;
            ensure!(
                position.iter().all(|v| v.is_finite()) && radius.is_finite(),
                "invalid NAV node"
            );
            let link_count = bytes.read_u32::<LittleEndian>()? as usize;
            ensure!(
                bytes.len() >= 28 && link_count <= (bytes.len() - 28) / 8,
                "invalid NAV link count"
            );
            let mut links = Vec::with_capacity(link_count);
            for _ in 0..link_count {
                let destination = bytes.read_u32::<LittleEndian>()? as usize;
                let cost = bytes.read_f32::<LittleEndian>()?;
                ensure!(
                    destination < count && cost.is_finite() && cost >= 0.,
                    "invalid NAV link"
                );
                links.push((destination, cost));
            }
            nodes.push(NavNode { position, links });
        }
        // The native spatial index's bounds and depth follow the nodes.
        ensure!(bytes.len() == 28, "invalid NAV spatial index footer");
        Ok(Self { nodes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_weighted_links_and_rejects_out_of_range_destinations() {
        let mut data = Vec::new();
        data.extend(1u32.to_le_bytes());
        for value in [1_f32, 2., 3., 3.5] {
            data.extend(value.to_le_bytes());
        }
        data.extend(1u32.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        data.extend(4_f32.to_le_bytes());
        data.extend([0; 28]);
        let graph = NavGraph::read(&data).unwrap();
        assert_eq!(graph.nodes[0].position, [1., 2., 3.]);
        assert_eq!(graph.nodes[0].links, [(0, 4.)]);
        assert!(NavGraph::read(&data[..data.len() - 1]).is_err());
        data[24] = 1;
        assert!(NavGraph::read(&data).is_err());
    }
}
