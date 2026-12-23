#[derive(Debug, Clone, Copy)]
pub(super) struct Fly {
    pub x: f32,
    pub y: f32,
    pub target: [f32; 2],
    pub speed: f32,
    pub fast: bool,
    pub gold: bool,
    pub value: i32,
    pub hit: bool,
    pub fall_speed: f32,
    pub gone: bool,
    pub boundary_hits: i32,
    pub new_target: bool,
}

#[derive(Debug, Default)]
pub(super) struct KillFlyer {
    pub flies: Vec<Fly>,
    pub hits: i32,
    pub score: i32,
}

impl KillFlyer {
    pub fn reset(&mut self, draw: &mut impl FnMut(i32) -> i32) {
        self.hits = 0;
        self.score = 0;
        self.flies = (0..3)
            .map(|i| {
                let speed = 0.8 + (draw(12) - 6) as f32 * 0.1;
                Fly {
                    x: 400.,
                    y: 300.,
                    target: [400., 300.],
                    speed,
                    fast: i == 0,
                    gold: i == 0,
                    value: if i == 0 {
                        100 + draw(100)
                    } else {
                        1 + draw(20)
                    },
                    hit: false,
                    fall_speed: 0.3,
                    gone: false,
                    boundary_hits: 0,
                    new_target: true,
                }
            })
            .collect();
    }

    pub fn step(&mut self, draw: &mut impl FnMut(i32) -> i32) {
        for fly in &mut self.flies {
            if fly.gone {
                continue;
            }
            if fly.hit {
                fly.y += fly.fall_speed;
                fly.fall_speed += 0.01;
                if fly.y >= 544. {
                    fly.gone = true;
                    self.score += fly.value;
                }
                continue;
            }
            if fly.new_target {
                fly.target = [draw(800) as f32, draw(600) as f32];
                fly.new_target = false;
            }
            let speed = fly.speed * if fly.fast { 1.6 } else { 1. };
            let mut reached_x = false;
            let mut reached_y = false;
            if fly.x != fly.target[0] {
                let x = fly.x;
                fly.x = (fly.x + (fly.target[0] - fly.x).signum() * speed)
                    .clamp(fly.x.min(fly.target[0]), fly.x.max(fly.target[0]));
                reached_x = fly.x == fly.target[0] && x != fly.target[0];
            }
            if !reached_x && fly.y != fly.target[1] {
                let y = fly.y;
                fly.y = (fly.y + (fly.target[1] - fly.y).signum() * speed)
                    .clamp(fly.y.min(fly.target[1]), fly.y.max(fly.target[1]));
                reached_y = fly.y == fly.target[1] && y != fly.target[1];
            }
            if reached_x || reached_y {
                fly.new_target = true;
            }
            if fly.x <= 28. || fly.x >= 772. || fly.y <= 28. || fly.y >= 572. {
                fly.boundary_hits += 1;
                if fly.boundary_hits >= 2 {
                    fly.gone = true;
                }
                fly.new_target = true;
            }
        }
    }

    pub fn click(&mut self, x: f32, y: f32) {
        for fly in &mut self.flies {
            if fly.hit || fly.gone {
                continue;
            }
            if x - 32. < fly.x + 16.
                && x + 13. > fly.x - 16.
                && y - 29. < fly.y + 16.
                && y + 16. > fly.y - 16.
            {
                fly.hit = true;
                fly.fall_speed = 0.3;
                self.hits += 1;
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_flyer_native_speed_gold_and_hit_score() {
        let mut state = KillFlyer::default();
        state.reset(&mut |limit| if limit == 12 { 6 } else { 0 });
        assert_eq!(state.flies.len(), 3);
        assert_eq!(state.flies[0].value, 100);
        assert_eq!(state.flies[1].value, 1);
        assert_eq!(state.flies[0].speed, 0.8);
        state.flies[0].target = [500., 300.];
        state.flies[0].new_target = false;
        state.step(&mut |_| 400);
        assert!((state.flies[0].x - 401.28).abs() < 0.001);
        state.click(400., 300.);
        assert!(state.flies[0].hit);
        for _ in 0..200 {
            state.step(&mut |_| 400);
        }
        assert_eq!(state.hits, 1);
        assert_eq!(state.score, 100);
    }

    #[test]
    fn kill_flyer_native_boundary_retires_after_two_hits() {
        let mut state = KillFlyer::default();
        state.reset(&mut |limit| if limit == 12 { 6 } else { 0 });
        let fly = &mut state.flies[1];
        fly.x = 28.5;
        fly.target = [0., 300.];
        fly.new_target = false;
        state.step(&mut |_| 400);
        assert_eq!(state.flies[1].boundary_hits, 1);
        state.flies[1].target = [0., 300.];
        state.flies[1].new_target = false;
        state.step(&mut |_| 400);
        assert!(state.flies[1].gone);
    }

    #[test]
    fn kill_flyer_reselects_target_when_either_axis_arrives() {
        let mut state = KillFlyer::default();
        state.reset(&mut |limit| if limit == 12 { 6 } else { 0 });
        let fly = &mut state.flies[1];
        fly.new_target = false;
        fly.target = [400.8, 500.];
        state.step(&mut |_| 400);
        assert!(state.flies[1].new_target);
        assert_eq!(state.flies[1].y, 300.);
        state.step(&mut |limit| if limit == 800 { 100 } else { 200 });
        assert_eq!(state.flies[1].target, [100., 200.]);
    }
}
