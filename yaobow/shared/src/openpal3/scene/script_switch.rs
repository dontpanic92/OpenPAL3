use anyhow::{Context, Result, ensure};
use radiance::math::Vec3;

use super::{ScriptPathObject, ScriptPathRestorePose};
use crate::openpal3::loaders::scn_loader::ScnNode;

#[derive(Clone, Copy)]
pub struct ScriptSwitchObject<'a> {
    pub node: &'a ScnNode,
    pub source_ordinal: u8,
    pub parent_layer: usize,
    pub pose: ScriptPathRestorePose,
}

#[derive(Debug)]
pub struct ScriptSwitchRaster {
    pub source_ordinal: u8,
    pub coordinate_layer: usize,
    pub grid_layer: usize,
    pub pose: ScriptPathRestorePose,
    pub remove: bool,
}

#[derive(Debug)]
pub struct ScriptSwitchLinked {
    pub pose: ScriptPathRestorePose,
    pub layer: usize,
    pub parent_layer: usize,
}

/// No-rider type22 projection. Rasters retain their SCN frame and destination separately.
#[derive(Debug)]
pub struct ScriptSwitchNavigation {
    pub object: ScriptPathObject,
    pub work_state: u8,
    pub layer: usize,
    pub parent_layer: usize,
    pub position: Vec3,
    pub linked: Option<ScriptSwitchLinked>,
    pub rasters: Vec<ScriptSwitchRaster>,
}

impl ScriptSwitchNavigation {
    /// Some(saved) projects 42b5b0; None projects standalone 42b350 synchronization.
    /// The lookup is a read-only saved-catalog query, not a live-object switch query.
    /// `linked` must be the first matching live source record, including inactive records.
    pub fn new(
        parent: ScriptSwitchObject<'_>,
        saved: Option<&ScnNode>,
        work_state: u8,
        linked: Option<ScriptSwitchObject<'_>>,
        rider_attached: bool,
        saved_switch: impl FnOnce(&[u8], u8) -> Result<bool>,
    ) -> Result<Self> {
        ensure!(!rider_attached, "PAL3 type22 rider ownership is unbound");
        let node = saved.unwrap_or(parent.node);
        ensure!(
            parent.node.node_type as u8 == 22
                && node.node_type as u8 == 22
                && parent.node.index == node.index
                && node.index <= 255,
            "Unverified PAL3 type22 restoration identity"
        );
        ensure!(
            parent.node.nav_layer as u8 == node.nav_layer as u8,
            "Unverified PAL3 type22 saved layer change"
        );
        let mut layer = node.nav_layer as u8 as usize;
        ensure!(
            parent.source_ordinal != 255 && layer < 2 && parent.parent_layer < 2,
            "Unverified PAL3 type22 registration"
        );
        let mut pose = ScriptPathRestorePose {
            position: parent.pose.position,
            yaw: node.rotation,
        };
        pose.ensure_finite()?;
        let synchronize = saved.is_none() || work_state == 2;
        let mut raises = usize::from(saved.is_some() && work_state == 2);
        if synchronize {
            if let Some((name, id)) = saved_reference(node)? {
                raises += usize::from(saved_switch(name, id)?);
            }
        }
        let mut object = ScriptPathObject::restored_for_node(node);
        let mut work_state = work_state;
        let mut parent_layer = parent.parent_layer;
        let mut rasters = vec![];
        if raises != 0 {
            pose.position.y = node.ladder_nav_coord1.0 as f32;
            object.pass_state = true;
            work_state = 2;
            if node.ladder_nav_coord1.1 != 0 {
                layer = 1;
                parent_layer = 1;
                for _ in 0..raises {
                    for (grid_layer, remove) in [(0, true), (1, false)] {
                        rasters.push(ScriptSwitchRaster {
                            source_ordinal: parent.source_ordinal,
                            coordinate_layer: 1,
                            grid_layer,
                            pose,
                            remove,
                        });
                    }
                }
            }
        }
        let linked = if synchronize {
            linked
                .map(|child| -> Result<_> {
                    ensure!(
                        child.source_ordinal != 255
                            && child.source_ordinal != parent.source_ordinal
                            && child.node.index <= 255
                            && child.node.index == node.ladder_nav_coord2.0 as u16
                            && child.node.node_type as u8 == 7,
                        "Unverified PAL3 type22 linked object"
                    );
                    let old_layer = child.node.nav_layer as u8 as usize;
                    ensure!(
                        old_layer < 2 && child.parent_layer < 2,
                        "Unverified PAL3 type22 linked registration"
                    );
                    let mut child_pose = child.pose;
                    child_pose.position.y = pose.position.y;
                    child_pose.ensure_finite()?;
                    let mut child_parent = child.parent_layer;
                    if old_layer != layer {
                        for (grid_layer, remove) in [(child.parent_layer, true), (layer, false)] {
                            rasters.push(ScriptSwitchRaster {
                                source_ordinal: child.source_ordinal,
                                coordinate_layer: old_layer,
                                grid_layer,
                                pose: child_pose,
                                remove,
                            });
                        }
                        child_parent = layer;
                    }
                    Ok(ScriptSwitchLinked {
                        pose: child_pose,
                        layer,
                        parent_layer: child_parent,
                    })
                })
                .transpose()?
        } else {
            None
        };
        let mut position = pose.position;
        if saved.is_some() && node.dw184.get(5).copied().unwrap_or(0) != 0 {
            position = node.position;
        }
        ScriptPathRestorePose {
            position,
            yaw: pose.yaw,
        }
        .ensure_finite()?;
        Ok(Self {
            object,
            work_state,
            layer,
            parent_layer,
            position,
            linked,
            rasters,
        })
    }
}

fn saved_reference(node: &ScnNode) -> Result<Option<(&[u8], u8)>> {
    if node.b14a.first().copied().unwrap_or(0) == 0 {
        return Ok(None);
    }
    let id = *node.b14a.get(32).context("Missing PAL3 saved-switch ID")?;
    if id == 255 {
        return Ok(None);
    }
    let end = node.b14a[..32]
        .iter()
        .position(|&b| b == 0)
        .context("Unterminated PAL3 saved-switch scene")?;
    Ok(Some((&node.b14a[..end], id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(node: &ScnNode, source_ordinal: u8) -> ScriptSwitchObject<'_> {
        ScriptSwitchObject {
            node,
            source_ordinal,
            parent_layer: 0,
            pose: ScriptPathRestorePose {
                position: Vec3::new(12., 10., 24.),
                yaw: node.rotation,
            },
        }
    }

    #[test]
    fn restore_and_sync_keep_repeat_switches_and_late_position_order() {
        let current = crate::openpal3::scene::mechanism_tests::node(1, 22, u16::MAX);
        let child = crate::openpal3::scene::mechanism_tests::node(2, 7, u16::MAX);
        let mut saved = current.clone();
        saved.active = 0;
        saved.w24 = 0xa5;
        saved.ladder_nav_coord1 = (57, 1);
        saved.ladder_nav_coord2.0 = 2;
        saved.b14a = vec![0; 34];
        saved.b14a[..6].copy_from_slice(b"other\0");
        saved.b14a[32] = 44;
        saved.dw184 = vec![0; 6];
        saved.dw184[5] = 1;
        saved.position = Vec3::new(60., 17., -12.);
        let mut queries = 0;
        let plan = ScriptSwitchNavigation::new(
            object(&current, 0),
            Some(&saved),
            2,
            Some(object(&child, 1)),
            false,
            |name, id| {
                queries += 1;
                assert_eq!((name, id), (&b"other"[..], 44));
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(queries, 1);
        assert_eq!(plan.rasters.len(), 6);
        for raster in &plan.rasters[..4] {
            assert_eq!(raster.coordinate_layer, 1);
            assert_eq!(raster.grid_layer, usize::from(!raster.remove));
        }
        assert_eq!(plan.rasters[5].coordinate_layer, 0);
        assert_eq!(plan.rasters[5].grid_layer, 1);
        assert_eq!(plan.position.y, 17.);
        assert_eq!(plan.linked.unwrap().pose.position.y, 57.);
        assert!(plan.object.pass_state);
        assert!(!plan.object.active);

        let plan = ScriptSwitchNavigation::new(
            object(&current, 0),
            Some(&saved),
            0,
            Some(object(&child, 1)),
            false,
            |_, _| panic!("work0 restore must not synchronize"),
        )
        .unwrap();
        assert!(plan.rasters.is_empty() && plan.linked.is_none());
        assert_eq!(plan.position.y, 17.);
        assert!(!plan.object.pass_state);
        let plan = ScriptSwitchNavigation::new(
            object(&saved, 0),
            None,
            0,
            Some(object(&child, 1)),
            false,
            |_, _| Ok(true),
        )
        .unwrap();
        assert_eq!(plan.rasters.len(), 4);
        assert_eq!(plan.position.y, 57.);
        assert_eq!(plan.work_state, 2);
    }

    #[test]
    fn switch_projection_gates_riders_aliases_and_malformed_lookups() {
        let mut node = crate::openpal3::scene::mechanism_tests::node(1, 22, u16::MAX);
        let child = crate::openpal3::scene::mechanism_tests::node(2, 7, u16::MAX);
        node.ladder_nav_coord2.0 = 2;
        assert!(
            ScriptSwitchNavigation::new(object(&node, 0), None, 0, None, true, |_, _| panic!(
                "rider must be gated before lookup"
            ))
            .is_err()
        );
        assert!(
            ScriptSwitchNavigation::new(
                object(&node, 0),
                None,
                0,
                Some(object(&child, 0)),
                false,
                |_, _| Ok(false)
            )
            .is_err()
        );
        node.ladder_nav_coord2.0 = 258;
        assert!(
            ScriptSwitchNavigation::new(
                object(&node, 0),
                None,
                0,
                Some(object(&child, 1)),
                false,
                |_, _| Ok(false)
            )
            .is_err()
        );
        node.ladder_nav_coord2.0 = 0xabcd0002u32 as i32;
        assert!(
            ScriptSwitchNavigation::new(
                object(&node, 0),
                None,
                0,
                Some(object(&child, 1)),
                false,
                |_, _| Ok(false)
            )
            .is_ok()
        );
        node.b14a = vec![1; 33];
        assert!(
            ScriptSwitchNavigation::new(object(&node, 0), None, 0, None, false, |_, _| Ok(false))
                .is_err()
        );
        assert!(
            ScriptSwitchNavigation::new(
                object(&node, 0),
                Some(&node),
                0,
                None,
                false,
                |_, _| panic!("unused malformed link must not be queried")
            )
            .is_ok()
        );
        node.b14a[32] = 255;
        assert!(
            ScriptSwitchNavigation::new(object(&node, 0), None, 0, None, false, |_, _| panic!(
                "ID255 disables the link before reading its name"
            ))
            .is_ok()
        );
    }
}
