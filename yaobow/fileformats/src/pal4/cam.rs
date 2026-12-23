use binrw::binrw;

use crate::utils::{Pal4NodeSection, SizedString};

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct CameraDataFile {
    count: u32,

    #[br(count = count)]
    data: Vec<CameraData>,
}

impl CameraDataFile {
    pub fn entries(&self) -> &[CameraData] {
        &self.data
    }

    pub fn get_camera_data(&self, name: &str) -> Option<&CameraData> {
        self.data
            .iter()
            .find(|entry| entry.name_bytes() == name.as_bytes())
    }
}

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct CameraData {
    name: SizedString,

    look_at: [f32; 3],
    pitch_yaw_roll: [f32; 3],
    unknown_i1: i32,
    unknown_i2: i32,
    distance: f32,
    coordinate_mode: i32,
    duration: f32,
    is_instant: i32,
    unknown_i5: i32,
    data: Pal4NodeSection,
}

#[derive(Debug, Clone, Copy)]
pub struct CameraOrbitTarget {
    pub look_at: [f32; 3],
    pub cached_eye: [f32; 3],
    pub cached_look_at: [f32; 3],
    pub distance: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct CameraInstantPose {
    pub look_at: [f32; 3],
    pub pitch_yaw_roll: [f32; 3],
    pub distance: f32,
    pub keep_target: bool,
}

impl CameraData {
    pub fn name_bytes(&self) -> &[u8] {
        let bytes = self.name.data();
        &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
    }

    pub fn name(&self) -> Option<String> {
        std::str::from_utf8(self.name_bytes())
            .ok()
            .map(str::to_owned)
    }

    pub fn get_look_at(&self) -> [f32; 3] {
        self.look_at
    }

    pub fn get_position(&self) -> [f32; 3] {
        let p = &self.data.root.as_ref().unwrap().children[0].properties;
        [
            p[0].f32().unwrap(),
            p[1].f32().unwrap(),
            p[2].f32().unwrap(),
        ]
    }

    pub fn keyframes(&self) -> Vec<[f32; 3]> {
        let Some(root) = self.data.root.as_ref() else {
            return Vec::new();
        };
        root.children
            .iter()
            .filter_map(|child| {
                let p = &child.properties;
                Some([p.get(0)?.f32()?, p.get(1)?.f32()?, p.get(2)?.f32()?])
            })
            .collect()
    }

    pub fn duration(&self) -> f32 {
        self.duration
    }

    pub fn is_instant(&self) -> bool {
        self.is_instant != 0
    }

    pub fn instant_pose(&self) -> Option<CameraInstantPose> {
        if self.is_instant != 1
            || !self
                .look_at
                .into_iter()
                .chain(self.pitch_yaw_roll)
                .chain([self.distance])
                .all(f32::is_finite)
        {
            return None;
        }
        Some(CameraInstantPose {
            look_at: self.look_at,
            pitch_yaw_roll: self.pitch_yaw_roll,
            distance: self.distance,
            keep_target: self.coordinate_mode != 0,
        })
    }

    /// The bounded noninstant orbit family. Native startup derives angular
    /// deltas from the named cached vectors, not the header's Euler fields.
    pub fn orbit_target(&self) -> Option<CameraOrbitTarget> {
        self.decode_orbit_target(1)
    }

    /// The timed variant that interpolates the eye instead of the look-at.
    pub fn eye_orbit_target(&self) -> Option<CameraOrbitTarget> {
        self.decode_orbit_target(0)
    }

    fn decode_orbit_target(&self, coordinate_mode: i32) -> Option<CameraOrbitTarget> {
        if self.is_instant != 0
            || self.coordinate_mode != coordinate_mode
            || self.unknown_i1 != -1
            || self.unknown_i2 != -1
            || self.unknown_i5 != 0
            || !self.duration.is_finite()
            || self.duration <= 0.
            || !self.distance.is_finite()
            || self.distance <= 0.
        {
            return None;
        }
        let node = self.data.root.as_ref()?.get_child_by_name("SCLD_Extend")?;
        let vector = |prefix: &str| {
            let mut result = [0.; 3];
            for (value, axis) in result.iter_mut().zip(["x", "y", "z"]) {
                *value = node
                    .get_property_by_name(&format!("SCLD_Extend_{prefix}_{axis}"))?
                    .f32()?;
                if !value.is_finite() {
                    return None;
                }
            }
            Some(result)
        };
        let target = CameraOrbitTarget {
            look_at: self.look_at,
            cached_eye: vector("eye")?,
            cached_look_at: vector("lookat")?,
            distance: self.distance,
        };
        target
            .look_at
            .iter()
            .all(|value| value.is_finite())
            .then_some(target)
    }

    /// Raw fields retained for camera-data diagnostics.
    pub fn debug_fields(&self) -> (i32, i32, f32, i32, f32, i32, i32) {
        (
            self.unknown_i1,
            self.unknown_i2,
            self.distance,
            self.coordinate_mode,
            self.duration,
            self.is_instant,
            self.unknown_i5,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::CameraData;
    use crate::utils::{Pal4Node, Pal4NodeProperty, Pal4NodePropertyValue, Pal4NodeSection};
    use binrw::BinRead;

    #[test]
    fn camera_orbit_uses_named_vectors_and_rejects_unsupported_fields() {
        let mut section =
            Pal4NodeSection::read(&mut std::io::Cursor::new([2, 0, 0, 0, 2, 0, 0, 0])).unwrap();
        let properties = [
            ("eye_x", 10.),
            ("eye_y", 20.),
            ("eye_z", 30.),
            ("lookat_x", 4.),
            ("lookat_y", 5.),
            ("lookat_z", 6.),
        ]
        .into_iter()
        .map(|(name, value)| {
            Pal4NodeProperty::Float(Pal4NodePropertyValue {
                name: format!("SCLD_Extend_{name}").into(),
                value,
            })
        })
        .collect();
        section.root = Some(Pal4Node {
            name: "root".into(),
            property_count: 0,
            properties: Vec::new(),
            children_count: 1,
            children: vec![Box::new(Pal4Node {
                name: "SCLD_Extend".into(),
                property_count: 6,
                properties,
                children_count: 0,
                children: Vec::new(),
            })],
        });
        let mut data = CameraData {
            name: "camera".into(),
            look_at: [1., 2., 3.],
            pitch_yaw_roll: [0.; 3],
            unknown_i1: -1,
            unknown_i2: -1,
            distance: 30.,
            coordinate_mode: 1,
            duration: 2.,
            is_instant: 0,
            unknown_i5: 0,
            data: section,
        };
        let target = data.orbit_target().unwrap();
        assert_eq!(target.cached_eye, [10., 20., 30.]);
        assert_eq!(target.cached_look_at, [4., 5., 6.]);
        let node = &mut data.data.root.as_mut().unwrap().children[0];
        node.properties.reverse();
        assert_eq!(data.orbit_target().unwrap().cached_eye, target.cached_eye);
        data.coordinate_mode = 0;
        assert!(data.orbit_target().is_none());
        assert_eq!(
            data.eye_orbit_target().unwrap().cached_eye,
            target.cached_eye
        );
        data.coordinate_mode = 1;
        assert!(data.eye_orbit_target().is_none());
        data.is_instant = 1;
        assert!(data.orbit_target().is_none());
        data.is_instant = 0;
        data.unknown_i1 = 1;
        assert!(data.orbit_target().is_none());
        data.unknown_i1 = -1;
        data.unknown_i2 = 1;
        assert!(data.orbit_target().is_none());
        data.unknown_i2 = -1;
        data.duration = f32::NAN;
        assert!(data.orbit_target().is_none());
        data.duration = 2.;
        data.distance = f32::INFINITY;
        assert!(data.orbit_target().is_none());
        data.distance = target.distance;
        if let Pal4NodeProperty::Float(property) =
            &mut data.data.root.as_mut().unwrap().children[0].properties[0]
        {
            property.value = f32::NAN;
        }
        assert!(data.orbit_target().is_none());
        data.data.root.as_mut().unwrap().children[0]
            .properties
            .clear();
        assert!(data.orbit_target().is_none());
    }
}
