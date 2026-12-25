use fileformats::pal5::pth::CameraTrack;
use radiance::math::Vec3;

const SUBDIVISIONS: usize = 30;
pub(super) const LOOK_HEIGHT: f32 = 30.0;

pub(super) struct PathCamera {
    eye: SampledTrack,
    guide_origin: Vec3,
    guide_axis: Vec3,
    guide_axis_squared: f32,
    guide_remap: Vec<[f32; 2]>,
}

pub(super) struct TimedPathCamera {
    eye: SampledTrack,
    look: SampledTrack,
    duration: f32,
}

impl TimedPathCamera {
    pub(super) fn new(eye: &CameraTrack, look: &CameraTrack, seconds: f64) -> Option<Self> {
        let duration = seconds.trunc();
        (duration >= 1. && duration <= f64::from(i32::MAX)).then_some(())?;
        Some(Self {
            eye: SampledTrack::new(eye)?,
            look: SampledTrack::new(look)?,
            duration: duration as f32,
        })
    }

    pub(super) fn pose(&self, elapsed_seconds: f32) -> (Vec3, Vec3) {
        let progress = (elapsed_seconds / self.duration).min(1.);
        (self.eye.sample(progress), self.look.sample(progress))
    }
}

impl PathCamera {
    pub(super) fn new(eye: &CameraTrack, guide: &CameraTrack) -> Option<Self> {
        let guide_curve = SampledTrack::new(guide)?;
        let guide_origin = guide_curve.sample(0.);
        let guide_end = guide_curve.sample(1.);
        let guide_axis = Vec3::new(
            guide_end.x - guide_origin.x,
            0.,
            guide_end.z - guide_origin.z,
        );
        let guide_axis_squared = dot_xz(guide_axis, guide_axis);
        (guide_axis_squared > 0. && guide_axis_squared.is_finite()).then_some(())?;
        Some(Self {
            eye: SampledTrack::new(eye)?,
            guide_origin,
            guide_axis,
            guide_axis_squared,
            guide_remap: guide_curve.remap,
        })
    }

    pub(super) fn pose(&self, actor: [f32; 3]) -> (Vec3, Vec3) {
        let actor = Vec3::new(actor[0], actor[1], actor[2]);
        let progress = (dot_xz(Vec3::sub(&actor, &self.guide_origin), self.guide_axis)
            / self.guide_axis_squared)
            .clamp(0., 1.);
        let eye_progress = remap_progress(&self.guide_remap, progress, 1);
        let look = Vec3::new(actor.x, actor.y + LOOK_HEIGHT, actor.z);
        (self.eye.sample(eye_progress), look)
    }
}

fn dot_xz(a: Vec3, b: Vec3) -> f32 {
    a.x * b.x + a.z * b.z
}

fn ordered_remap(track: &CameraTrack) -> Option<Vec<[f32; 2]>> {
    let mut pairs = track.remap.clone();
    pairs.sort_by(|a, b| a[0].total_cmp(&b[0]));
    if pairs.first() != Some(&[0., 0.])
        || pairs.last() != Some(&[1., 1.])
        || !pairs
            .windows(2)
            .all(|p| p[0][0] < p[1][0] && p[0][1] < p[1][1])
    {
        return None;
    }
    Some(pairs)
}

fn remap_progress(pairs: &[[f32; 2]], progress: f32, from: usize) -> f32 {
    if !(0. < progress && progress < 1.) {
        return progress;
    }
    let next = pairs.partition_point(|p| p[from] < progress);
    let [a, b] = [pairs[next - 1], pairs[next]];
    let t = (progress - a[from]) / (b[from] - a[from]);
    let to = 1 - from;
    a[to] + (b[to] - a[to]) * t
}

struct SampledTrack {
    points: Vec<Vec3>,
    distances: Vec<f32>,
    remap: Vec<[f32; 2]>,
}

impl SampledTrack {
    fn new(track: &CameraTrack) -> Option<Self> {
        let points: Vec<_> = track
            .points
            .windows(4)
            .flat_map(|control| {
                (0..SUBDIVISIONS).map(move |i| {
                    let t = i as f32 * (1. / SUBDIVISIONS as f32);
                    let t2 = t * t;
                    let t3 = t * t2;
                    let weights = [
                        (-t3 + 3. * t2 - 3. * t + 1.) / 6.,
                        (3. * t3 - 6. * t2 + 4.) / 6.,
                        (-3. * t3 + 3. * t2 + 3. * t + 1.) / 6.,
                        t3 / 6.,
                    ];
                    let [x, y, z] = std::array::from_fn(|axis| {
                        control.iter().zip(weights).map(|(p, w)| p[axis] * w).sum()
                    });
                    Vec3::new(x, y, z)
                })
            })
            .collect();
        let mut distances = Vec::with_capacity(points.len());
        distances.push(0.);
        for pair in points.windows(2) {
            let distance = distances.last().unwrap() + Vec3::sub(&pair[1], &pair[0]).norm();
            distances.push(distance);
        }
        let total = *distances.last()?;
        (total > 0. && total.is_finite()).then_some(())?;
        Some(Self {
            points,
            distances,
            remap: ordered_remap(track)?,
        })
    }

    fn sample(&self, progress: f32) -> Vec3 {
        let distance = remap_progress(&self.remap, progress, 0) * self.distances.last().unwrap();
        let ends = &self.distances[1..];
        let i = ends.partition_point(|&end| end < distance);
        let start = self.points[i];
        let end = self.points[i + 1];
        let length = Vec3::sub(&end, &start).norm();
        if length == 0. {
            return start;
        }
        // Both retail samplers subtract the cumulative segment end, then
        // apply that signed fraction from the leading sample.
        let t = (distance - ends[i]) / length;
        Vec3::new(
            start.x + (end.x - start.x) * t,
            start.y + (end.y - start.y) * t,
            start.z + (end.z - start.z) * t,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn straight(points: [[f32; 3]; 4]) -> CameraTrack {
        CameraTrack {
            points: points.into(),
            remap: vec![[0., 0.], [1., 1.]],
        }
    }

    #[test]
    fn samples_the_b_spline_by_distance_with_the_retail_segment_offset() {
        let track = straight([[0., 0., 0.], [30., 0., 0.], [60., 0., 0.], [90., 0., 0.]]);
        let curve = SampledTrack::new(&track).unwrap();
        assert_eq!(curve.points.len(), 30);
        assert!((curve.sample(0.).x - 29.).abs() < 0.001);
        assert!((curve.sample(0.5).x - 43.5).abs() < 0.001);
        assert!((curve.sample(1.).x - 58.).abs() < 0.001);
    }

    #[test]
    fn timed_path_samples_independent_remaps_and_holds_the_endpoint() {
        let mut eye = straight([[0., 0., 0.], [30., 0., 0.], [60., 0., 0.], [90., 0., 0.]]);
        eye.remap.insert(1, [0.5, 0.75]);
        let mut look = straight([[0., 0., 0.], [0., 0., 30.], [0., 0., 60.], [0., 0., 90.]]);
        look.remap.insert(1, [0.5, 0.25]);
        let camera = TimedPathCamera::new(&eye, &look, 2.9).unwrap();
        let (start_eye, start_look) = camera.pose(0.);
        assert!((start_eye.x - 29.).abs() < 0.001);
        assert!((start_look.z - 29.).abs() < 0.001);
        let (mid_eye, mid_look) = camera.pose(1.);
        assert!((mid_eye.x - 50.75).abs() < 0.001);
        assert!((mid_look.z - 36.25).abs() < 0.001);
        for elapsed in [2., 10.] {
            let (end_eye, end_look) = camera.pose(elapsed);
            assert!((end_eye.x - 58.).abs() < 0.001);
            assert!((end_look.z - 58.).abs() < 0.001);
        }
        assert!(TimedPathCamera::new(&eye, &look, 0.9).is_none());
    }

    #[test]
    fn projects_live_xz_onto_the_guide_then_remaps_with_both_tracks() {
        let mut eye = straight([
            [0., 80., 0.],
            [30., 80., 0.],
            [60., 80., 0.],
            [90., 80., 0.],
        ]);
        eye.remap.insert(1, [0.25, 0.75]);
        let mut guide = straight([[0., 0., 0.], [0., 0., 30.], [0., 0., 60.], [0., 0., 90.]]);
        guide.remap.insert(1, [0.25, 0.5]);
        let camera = PathCamera::new(&eye, &guide).unwrap();
        let (eye, look) = camera.pose([500., 200., 43.5]);
        assert!((eye.x - 50.75).abs() < 0.001);
        assert_eq!([look.x, look.y, look.z], [500., 230., 43.5]);
        assert!((camera.pose([500., 200., -10.]).0.x - 29.).abs() < 0.001);
        assert!((camera.pose([500., 200., 100.]).0.x - 58.).abs() < 0.001);
    }
}
