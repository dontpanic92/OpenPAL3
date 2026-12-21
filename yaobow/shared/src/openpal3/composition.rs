use super::states::inventory::InventoryState;

pub(crate) struct Recipe {
    pub product: i32,
    pub ingredients: [i32; 3],
    pub initial_rates: [f32; 5],
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub success: bool,
    pub losses: Vec<(i32, usize)>,
}

// PAL3 initializes these in catalog order at 0x487480 and 0x40931c.
pub(crate) const RECIPES: [Recipe; 8] = [
    Recipe {
        product: 0x183a,
        ingredients: [0x1839, 0x1839, 0],
        initial_rates: [0.6, 0.8, 0.4, 0.4, 0.4],
    },
    Recipe {
        product: 0x183c,
        ingredients: [0x183b, 0x183b, 0],
        initial_rates: [0.4, 0.2, 0.2, 0.4, 0.4],
    },
    Recipe {
        product: 0x1842,
        ingredients: [0x183c, 0x1840, 0],
        initial_rates: [0.05, 0.2, 0.05, 0.1, 0.05],
    },
    Recipe {
        product: 0x183e,
        ingredients: [0x183d, 0x183d, 0],
        initial_rates: [0.4, 0.4, 0.8, 0.6, 0.4],
    },
    Recipe {
        product: 0x184f,
        ingredients: [0x1846, 0x1847, 0],
        initial_rates: [0.2, 0.1, 0.1, 0.4, 0.2],
    },
    Recipe {
        product: 0x1856,
        ingredients: [0x1848, 0x184b, 0x1850],
        initial_rates: [0.9, 1.0, 0.9, 0.9, 0.9],
    },
    Recipe {
        product: 0x1850,
        ingredients: [0x1849, 0x184a, 0],
        initial_rates: [0.2, 0.1, 0.1, 0.2, 0.4],
    },
    Recipe {
        product: 0x1840,
        ingredients: [0x183e, 0x183e, 0x183e],
        initial_rates: [0.05, 0.05, 0.2, 0.1, 0.05],
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Blocked {
    Unavailable,
    Ingredients,
    Full,
}

impl Blocked {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "尚未习得合成术",
            Self::Ingredients => "合成元素不够",
            Self::Full => "道具栏巳满",
        }
    }
}

impl Recipe {
    pub(crate) fn check(&self, bag: &InventoryState) -> Result<(), Blocked> {
        let inputs = self.ingredients.map(|id| id as u32);
        let [first, second, _] = inputs;
        let count = bag.quantity(first);
        // 0x48cce0 checks the first two stacks; slot three is only used
        // for the repeated-input count and the later consumption pass.
        if first == second {
            if count < inputs.into_iter().filter(|&id| id == first).count() as i32 {
                return Err(Blocked::Ingredients);
            }
        } else if count < 1 || bag.quantity(second) < 1 {
            return Err(Blocked::Ingredients);
        }
        if bag.quantity(self.product as u32) >= 99 {
            return Err(Blocked::Full);
        }
        Ok(())
    }

    pub(crate) fn consume(&self, bag: &mut InventoryState, success: bool) -> Outcome {
        let mut losses = Vec::new();
        if success {
            bag.add_stack(self.product as u32, 1);
        }
        let inputs = self.ingredients.map(|id| id as u32);
        if inputs[0] == inputs[1] {
            let mut count = 0;
            for id in inputs.into_iter().filter(|&id| id != 0) {
                bag.remove_one(id);
                count += 1;
            }
            losses.push((self.ingredients[0], count));
        } else {
            // Both native result loops advance the bag index even when
            // removal compacts the current row (0x48d2c7 / 0x48d4c4).
            let mut index = 0;
            while let Some(stack) = bag.stacks().get(index) {
                if inputs.contains(&stack.id) && stack.id != 0 {
                    losses.push((stack.id as i32, 1));
                    bag.remove_one(stack.id);
                }
                index += 1;
            }
        }
        Outcome { success, losses }
    }
}

pub(crate) fn initial_rates() -> [[f32; 5]; 8] {
    RECIPES.map(|recipe| recipe.initial_rates)
}

pub(crate) fn percent(rate: f32) -> i32 {
    (f64::from(rate) * 100.) as i32
}

pub(crate) fn roll_threshold(rate: f32) -> u16 {
    // 0x48cfb0 truncates the percent, stores the scaled value as f32,
    // then converts to an integer with the current nearest-even mode.
    ((f64::from(percent(rate)) * f64::from(10.24f32)) as f32).round_ties_even() as u16
}

pub(crate) fn recipe_index(product: i32) -> Option<i32> {
    RECIPES
        .iter()
        .position(|recipe| recipe.product == product)
        .map(|index| index as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_recipe_uses_native_admission_and_live_bag_index_order() {
        let recipe = &RECIPES[5];
        let mut bag = InventoryState::default();
        bag.add_stack(0x1848, 1);
        assert_eq!(recipe.check(&bag), Err(Blocked::Ingredients));
        bag.add_stack(0x184b, 1);
        assert_eq!(recipe.check(&bag), Ok(()));
        bag.add_stack(0x1856, 99);
        assert_eq!(recipe.check(&bag), Err(Blocked::Full));
        bag.remove_stack(0x1856);
        bag.add_stack(0x1850, 2);
        assert_eq!(
            recipe.consume(&mut bag, true).losses,
            [(0x1848, 1), (0x1850, 1)]
        );
        assert_eq!(bag.quantity(0x1848), 0);
        assert_eq!(bag.quantity(0x184b), 1);
        assert_eq!(bag.quantity(0x1850), 1);
        assert_eq!(bag.quantity(0x1856), 1);
    }

    #[test]
    fn native_roll_threshold_truncates_before_scaling_but_rounds_the_final_threshold() {
        for (rate, expected) in [(0.06, 51), (0.61, 625), (0.999_999_9, 1014), (1.0, 1024)] {
            assert_eq!(roll_threshold(rate), expected);
        }
    }
}
