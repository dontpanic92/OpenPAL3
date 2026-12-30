use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiPointer, UiRect},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::openpal4) enum QuantityDirection {
    Decrease,
    Increase,
}

impl QuantityDirection {
    pub fn delta(self) -> i32 {
        match self {
            Self::Decrease => -1,
            Self::Increase => 1,
        }
    }
}

pub(in crate::openpal4) struct QuantityStepper {
    cells: [UiRect; 3],
    value: i32,
    limit: i32,
}

impl QuantityStepper {
    pub fn new(x: f32, y: f32, width: f32, height: f32, value: i32, limit: i32) -> Self {
        Self {
            cells: std::array::from_fn(|i| UiRect::new(x + i as f32 * width, y, width, height)),
            value,
            limit,
        }
    }

    fn enabled(&self) -> [bool; 3] {
        [self.value > 0, true, self.value < self.limit]
    }

    pub fn hit(&self, pointer: UiPointer) -> Option<QuantityDirection> {
        let [minus, _, plus] = self.cells;
        let [can_decrease, _, can_increase] = self.enabled();
        if can_decrease && pointer.over(minus) {
            Some(QuantityDirection::Decrease)
        } else if can_increase && pointer.over(plus) {
            Some(QuantityDirection::Increase)
        } else {
            None
        }
    }

    pub fn paint(
        &self,
        ui: &ComRc<IUiHost>,
        scale: f32,
        enabled: bool,
        hovered: Option<QuantityDirection>,
    ) {
        let value = self.value.to_string();
        let hover_cell = hovered.map(|direction| (direction.delta() + 1) as usize);
        for (i, ((cell, cell_enabled), label)) in self
            .cells
            .into_iter()
            .zip(self.enabled())
            .zip(["-", &value, "+"])
            .enumerate()
        {
            if hover_cell == Some(i) {
                ui.fill_rect(
                    cell.x,
                    cell.y,
                    cell.x + cell.width,
                    cell.y + cell.height,
                    1.,
                    1.,
                    1.,
                    0.2,
                );
            }
            let shade = if enabled && cell_enabled { 1. } else { 0.5 };
            ui.text_at_native(
                0,
                cell.x + 5. * scale,
                cell.y + 3. * scale,
                13. * scale,
                cell.width,
                0.,
                shade,
                shade,
                shade,
                1.,
                label,
            );
        }
    }
}

struct HeldQuantity<T> {
    target: T,
    delay: Option<f32>,
    remaining: f32,
}

impl<T> HeldQuantity<T> {
    fn new(target: T) -> Self {
        Self {
            target,
            delay: Some(0.2),
            remaining: 0.1,
        }
    }

    fn tick(&mut self, delta: f32) -> bool {
        if let Some(delay) = self.delay.as_mut() {
            if *delay >= delta {
                *delay -= delta;
                return false;
            }
            // The native scheduler scans newly armed repeats with the full frame delta.
            self.delay = None;
        }
        if self.remaining >= delta {
            self.remaining -= delta;
            return false;
        }
        self.remaining = (0.1 - (delta - self.remaining)).max(0.);
        true
    }
}

pub(in crate::openpal4) struct QuantityGesture<T> {
    held: Option<HeldQuantity<T>>,
}

impl<T: Copy + Eq> QuantityGesture<T> {
    pub fn new() -> Self {
        Self { held: None }
    }

    pub fn cancel(&mut self) {
        self.held = None;
    }

    #[cfg(test)]
    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// The list owns pointer capture; only the pressed binding and native
    /// repeat clock persist here, even if the row scrolls out of view.
    pub fn update(
        &mut self,
        pointer: UiPointer,
        hovered: Option<T>,
        delta: f32,
        still_bound: impl FnOnce(T) -> bool,
    ) -> (Option<T>, Option<T>) {
        if pointer.clicked {
            self.held = hovered.map(HeldQuantity::new);
        }
        let Some(mut held) = self.held.take().filter(|held| still_bound(held.target)) else {
            return (None, None);
        };
        if pointer.released {
            return (hovered.filter(|target| *target == held.target), None);
        }
        if !pointer.down {
            return (None, None);
        }
        let repeated = held.tick(delta).then_some(held.target);
        self.held = Some(held);
        (None, repeated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn quantity_buttons_use_their_painted_cells_and_disable_at_limits() {
        let (recording, ui) = RecordingUiHost::create();
        let hit =
            |stepper: &QuantityStepper, x| stepper.hit(UiPointer::new([x, 25.], false, false));
        let empty = QuantityStepper::new(10., 20., 16., 22., 0, 2);
        assert!(hit(&empty, 15.).is_none());
        assert!(hit(&empty, 30.).is_none());
        let plus = hit(&empty, 42.);
        assert!(matches!(plus, Some(QuantityDirection::Increase)));
        assert!(hit(&empty, 58.).is_none());
        empty.paint(&ui, 1.5, true, plus);
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::FillRect {
                x0: 42.,
                y0: 20.,
                x1: 58.,
                y1: 42.,
                a: 0.2,
                ..
            }
        )));
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, x: 17.5, y: 24.5, r: 0.5, .. } if s == "-"
        )));

        let full = QuantityStepper::new(10., 20., 16., 22., 2, 2);
        assert!(hit(&full, 44.).is_none());
        assert!(matches!(hit(&full, 15.), Some(QuantityDirection::Decrease)));
    }

    #[test]
    fn quantity_repeat_uses_strict_boundaries_and_carries_overshoot() {
        let mut hold = HeldQuantity::new(());
        assert!(!hold.tick(0.2));
        assert!(!hold.tick(0.1));
        assert!(hold.tick(0.125));
        assert!(!hold.tick(0.));
        assert!(hold.tick(0.025));
        assert!(!hold.tick(0.074));

        let mut hold = HeldQuantity::new(());
        assert!(hold.tick(0.25), "newly armed repeat sees full frame time");
    }
}
