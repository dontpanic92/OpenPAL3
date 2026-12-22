//! PAL5/PAL5Q vertical ground queries over authored map collision.

use anyhow::{Context, Result, ensure};
use fileformats::pal5::{
    ctr::{CtrFile, GrassLeaf},
    mp::{CELL_WORLD_SIZE, MpPatch, PATCH_EDGE, PATCH_WORLD_SIZE},
};

use super::{
    asset_loader::{AssetLoader, MapBlock},
    terrain::BLOCK_WORLD_SIZE,
};

const RAY_BOTTOM: f32 = -65535.0;
const NPC_PLACEMENT_RAY_TOP: f32 = 10_000.0;
const GROUND_MASK: u32 = 7;
const DISABLED_FACE: u32 = 0x8000_0000;

pub struct GroundCollision {
    blocks: Vec<GroundBlock>,
}

struct GroundBlock {
    origin: [f32; 2],
    edge: usize,
    leaves: Vec<Option<GroundLeaf>>,
}

struct GroundLeaf {
    grid: Option<Grid>,
    faces: Vec<[[f32; 3]; 3]>,
}

struct Grid {
    origin: [f32; 2],
    cols: usize,
    rows: usize,
    heights: Vec<f32>,
}

impl GroundCollision {
    pub(super) fn load(loader: &AssetLoader, map: &str, blocks: &[MapBlock]) -> Result<Self> {
        ensure!(
            !blocks.is_empty(),
            "map {map} has no terrain blocks for collision"
        );
        let blocks = blocks
            .iter()
            .map(|block| {
                let path = format!("/Map/{map}/{map}_{}_{}.ctr", block.row, block.col);
                let load = || {
                    let ctr = CtrFile::read(&loader.read_file(&path)?)?;
                    GroundBlock::new(
                        [
                            block.row as f32 * BLOCK_WORLD_SIZE,
                            block.col as f32 * BLOCK_WORLD_SIZE,
                        ],
                        ctr,
                        &block.mp.patches,
                    )
                };
                load().with_context(|| format!("loading ground collision {path}"))
            })
            .collect::<Result<_>>()?;
        Ok(Self { blocks })
    }

    pub fn npc_placement_height(&self, x: f32, z: f32) -> f32 {
        self.height_at(x, z, NPC_PLACEMENT_RAY_TOP).unwrap_or(0.0)
    }

    /// Highest eligible front-face intersection along the retail vertical segment.
    pub fn height_at(&self, x: f32, z: f32, ray_top: f32) -> Option<f32> {
        if ![x, z, ray_top].into_iter().all(f32::is_finite) || ray_top < RAY_BOTTOM {
            return None;
        }
        self.blocks
            .iter()
            .filter_map(|block| block.height_at(x, z, ray_top))
            .reduce(f32::max)
    }
}

impl GroundBlock {
    fn new(origin: [f32; 2], ctr: CtrFile, patches: &[MpPatch]) -> Result<Self> {
        let edge = 1 << ctr.depth;
        let mut leaves: Vec<_> = (0..edge * edge).map(|_| None).collect();
        for leaf in ctr.leaves {
            let patch_origin = [
                origin[0] + leaf.patch_x as f32 * PATCH_WORLD_SIZE,
                origin[1] + leaf.patch_z as f32 * PATCH_WORLD_SIZE,
            ];
            let patch = if leaf.patch_x >= 0 && leaf.patch_z >= 0 {
                patches.iter().find(|p| [p.min_x, p.min_z] == patch_origin)
            } else {
                None
            };
            let grid = Grid::new(&leaf, patch)?;
            let mut faces = Vec::new();
            for triangle in leaf.triangles {
                let flags = (triangle.color & 0xff00_ffff) | ((triangle.color & 0x00ff_0000) >> 4);
                if flags & GROUND_MASK == 0 || flags & DISABLED_FACE != 0 {
                    continue;
                }
                let vertex = |index: u16| -> Result<_> {
                    if flags & 1 == 0 {
                        return leaf
                            .vertices
                            .get(index as usize)
                            .copied()
                            .context("out-of-range collision vertex");
                    }
                    let patch =
                        patch.context("collision face has no corresponding terrain patch")?;
                    let index = index as usize;
                    Ok([
                        patch.min_x + (index % PATCH_EDGE) as f32 * CELL_WORLD_SIZE,
                        *patch
                            .heights
                            .get(index)
                            .context("out-of-range terrain collision vertex")?,
                        patch.min_z + (index / PATCH_EDGE) as f32 * CELL_WORLD_SIZE,
                    ])
                };
                let [a, b, c] = triangle.indices;
                faces.push([vertex(a)?, vertex(b)?, vertex(c)?]);
            }
            if grid.is_some() || !faces.is_empty() {
                leaves[leaf.tile_z as usize * edge + leaf.tile_x as usize] =
                    Some(GroundLeaf { grid, faces });
            }
        }
        Ok(Self {
            origin,
            edge,
            leaves,
        })
    }

    fn height_at(&self, x: f32, z: f32, ray_top: f32) -> Option<f32> {
        let span = BLOCK_WORLD_SIZE / self.edge as f32;
        let tiles = |value: f32, origin: f32| {
            let coord = (value - origin) / span;
            let last = self.edge as i32 - 1;
            (coord.ceil() as i32).saturating_sub(1).max(0)..=(coord.floor() as i32).min(last)
        };
        let mut best = None;
        for row in tiles(z, self.origin[1]) {
            for col in tiles(x, self.origin[0]) {
                let Some(leaf) = &self.leaves[row as usize * self.edge + col as usize] else {
                    continue;
                };
                let grid = leaf
                    .grid
                    .iter()
                    .flat_map(|grid| grid.faces_at(x, z))
                    .flatten();
                for face in grid.chain(leaf.faces.iter().copied()) {
                    if let Some(y) = face_height(face, x, z)
                        && (RAY_BOTTOM..=ray_top).contains(&y)
                        && best.is_none_or(|prior| y > prior)
                    {
                        best = Some(y);
                    }
                }
            }
        }
        best
    }
}

impl Grid {
    fn new(leaf: &GrassLeaf, patch: Option<&MpPatch>) -> Result<Option<Self>> {
        if leaf.density.is_empty() || leaf.patch_x < 0 || leaf.patch_z < 0 {
            return Ok(None);
        }
        let [left, top, right, bottom] = leaf.g;
        ensure!(
            0 <= left
                && left <= right
                && right < PATCH_EDGE as i32 - 1
                && 0 <= top
                && top <= bottom
                && bottom < PATCH_EDGE as i32 - 1,
            "invalid collision grid rectangle {:?}",
            leaf.g
        );
        let (cols, rows) = ((right - left + 1) as usize, (bottom - top + 1) as usize);
        ensure!(
            leaf.density.len() == cols * rows,
            "invalid collision grid cell count"
        );
        let patch = patch.context("collision grid has no corresponding terrain patch")?;
        let heights = (top as usize..=bottom as usize + 1)
            .flat_map(|row| {
                (left as usize..=right as usize + 1)
                    .map(move |col| patch.heights[row * PATCH_EDGE + col])
            })
            .collect();
        Ok(Some(Self {
            origin: [
                patch.min_x + left as f32 * CELL_WORLD_SIZE,
                patch.min_z + top as f32 * CELL_WORLD_SIZE,
            ],
            cols,
            rows,
            heights,
        }))
    }

    fn faces_at(&self, x: f32, z: f32) -> Option<[[[f32; 3]; 3]; 2]> {
        let col = (x - self.origin[0]) / CELL_WORLD_SIZE;
        let row = (z - self.origin[1]) / CELL_WORLD_SIZE;
        if !(0.0..=self.cols as f32).contains(&col) || !(0.0..=self.rows as f32).contains(&row) {
            return None;
        }
        let col = (col as usize).min(self.cols - 1);
        let row = (row as usize).min(self.rows - 1);
        let vertex = |col: usize, row: usize| {
            [
                self.origin[0] + col as f32 * CELL_WORLD_SIZE,
                self.heights[row * (self.cols + 1) + col],
                self.origin[1] + row as f32 * CELL_WORLD_SIZE,
            ]
        };
        let (tl, bl, tr, br) = (
            vertex(col, row),
            vertex(col, row + 1),
            vertex(col + 1, row),
            vertex(col + 1, row + 1),
        );
        Some([[tl, bl, tr], [tr, bl, br]])
    }
}

fn face_height([a, b, c]: [[f32; 3]; 3], x: f32, z: f32) -> Option<f32> {
    let (ux, uz) = (b[0] - a[0], b[2] - a[2]);
    let (vx, vz) = (c[0] - a[0], c[2] - a[2]);
    let det = ux * vz - uz * vx;
    if det >= -1e-8 {
        return None;
    }
    let (dx, dz) = (x - a[0], z - a[2]);
    let u = (dx * vz - dz * vx) / det;
    let v = (ux * dz - uz * dx) / det;
    // Retail expands the triangle edge tests by 1e-5 of the determinant.
    (u >= -1e-5 && v >= -1e-5 && u + v <= 1.0 + 1e-5)
        .then(|| a[1] + u * (b[1] - a[1]) + v * (c[1] - a[1]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::pal5::ctr::GrassTri;

    fn leaf() -> GrassLeaf {
        GrassLeaf {
            patch_x: -1,
            patch_z: -1,
            g: [0; 4],
            density: vec![],
            tile_x: 0,
            tile_z: 0,
            tiles_per_edge: 32,
            vertices: vec![],
            triangles: vec![],
        }
    }

    fn face(leaf: &mut GrassLeaf, y: f32, flags: u32, back_face: bool) {
        let a = leaf.vertices.len() as u16;
        leaf.vertices
            .extend([[0., y, 0.], [0., y, 20.], [20., y, 0.]]);
        leaf.triangles.push(GrassTri {
            indices: if back_face {
                [a, a + 2, a + 1]
            } else {
                [a, a + 1, a + 2]
            },
            color: flags,
        });
    }

    fn collision(leaf: GrassLeaf, origin: [f32; 2], patches: &[MpPatch]) -> GroundCollision {
        let ctr = CtrFile {
            version: 8,
            depth: 5,
            leaves: vec![leaf],
        };
        GroundCollision {
            blocks: vec![GroundBlock::new(origin, ctr, patches).unwrap()],
        }
    }

    #[test]
    fn vertical_query_selects_the_highest_eligible_front_face_on_the_segment() {
        let mut leaf = leaf();
        face(&mut leaf, 10., 4, false);
        face(&mut leaf, 25., 0x0003_0002, false);
        face(&mut leaf, 30., 0x0100_0002, false);
        face(&mut leaf, 35., 0x8000_0002, false);
        face(&mut leaf, 40., 0x10, false);
        face(&mut leaf, 45., 2, true);
        face(&mut leaf, -65536., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        assert_eq!(ground.height_at(2., 2., 50.), Some(30.));
        assert_eq!(ground.height_at(2., 2., 29.), Some(25.));
        assert_eq!(ground.height_at(2., 2., 20.), Some(10.));
        assert_eq!(ground.height_at(2., 2., 9.), None);
        assert_eq!(ground.height_at(20., 20., 50.), None);
    }

    #[test]
    fn npc_placement_uses_authored_ground_and_starts_at_zero_on_a_ray_miss() {
        let mut leaf = leaf();
        face(&mut leaf, 60., 2, false);
        face(&mut leaf, 10_001., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        assert_eq!(ground.npc_placement_height(2., 2.), 60.);
        assert_eq!(ground.npc_placement_height(20., 20.), 0.);
    }

    #[test]
    fn grid_uses_the_authored_patch_subrange_and_triangle_diagonal() {
        let mut leaf = leaf();
        leaf.patch_x = 0;
        leaf.patch_z = 0;
        leaf.tile_x = 1;
        leaf.g = [8, 0, 8, 0];
        leaf.density = vec![0];
        leaf.triangles.push(GrassTri {
            indices: [9, 26, 10],
            color: 1,
        });
        let x = BLOCK_WORLD_SIZE;
        let mut heights = vec![0.; PATCH_EDGE * PATCH_EDGE];
        heights[PATCH_EDGE + 9] = 100.;
        let patch = MpPatch {
            min_x: x,
            min_z: 0.,
            grass_anchor: [0.; 3],
            heights,
            normals: vec![],
            colors: vec![],
            tex_table: [0; 4],
            grass_texture_id: None,
            grass: vec![],
        };
        let ground = collision(leaf, [x, 0.], &[patch]);
        assert_eq!(ground.height_at(x + 170., 10., 100.), Some(0.));
        assert_eq!(ground.height_at(x + 175., 15., 100.), Some(50.));
        assert_eq!(ground.height_at(x + 185., 5., 100.), Some(25.));
        assert_eq!(ground.height_at(x + 150., 10., 100.), None);
        assert_eq!(ground.height_at(x + 195., 15., 100.), None);
    }
}
