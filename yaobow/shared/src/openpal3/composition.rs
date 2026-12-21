pub(crate) struct Recipe {
    pub product: i32,
    pub ingredients: [i32; 3],
    pub initial_rates: [f32; 5],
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

pub(crate) fn recipe_index(product: i32) -> Option<i32> {
    RECIPES
        .iter()
        .position(|recipe| recipe.product == product)
        .map(|index| index as i32)
}
