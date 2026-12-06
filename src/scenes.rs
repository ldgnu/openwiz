//! Tabla compartida de escenas WiZ.

pub const SCENES: [(u8, &str); 32] = [
    (1, "Ocean"),
    (2, "Romance"),
    (3, "Sunset"),
    (4, "Party"),
    (5, "Fireplace"),
    (6, "Cozy"),
    (7, "Forest"),
    (8, "Pastel colors"),
    (9, "Wake-up"),
    (10, "Bedtime"),
    (11, "Warm white"),
    (12, "Daylight"),
    (13, "Cool white"),
    (14, "Night light"),
    (15, "Focus"),
    (16, "Relax"),
    (17, "True colors"),
    (18, "TV time"),
    (19, "Plantgrowth"),
    (20, "Spring"),
    (21, "Summer"),
    (22, "Fall"),
    (23, "Deep dive"),
    (24, "Jungle"),
    (25, "Mojito"),
    (26, "Club"),
    (27, "Christmas"),
    (28, "Halloween"),
    (29, "Candlelight"),
    (30, "Golden white"),
    (31, "Pulse"),
    (32, "Steampunk"),
];

/// Escenas extra que el CLI acepta por ID/nombre pero que no entran en la
/// grilla 8×4 de la TUI.
pub const EXTRA_SCENES: [(u32, &str); 6] = [
    (33, "Diwali"),
    (34, "White"),
    (35, "Alarm"),
    (36, "Snowy sky"),
    (40, "Dim-to-warm"),
    (1000, "Rhythm"),
];

pub fn scene_name(id: u32) -> &'static str {
    if let Ok(id) = u8::try_from(id)
        && let Some((_, name)) = SCENES.iter().find(|(scene_id, _)| *scene_id == id)
    {
        return name;
    }
    EXTRA_SCENES
        .iter()
        .find(|(scene_id, _)| *scene_id == id)
        .map(|(_, name)| *name)
        .unwrap_or("desconocida")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn scenes_are_the_expected_32_without_duplicates() {
        assert_eq!(SCENES.len(), 32);
        for (index, (id, name)) in SCENES.iter().enumerate() {
            assert_eq!(*id, index as u8 + 1);
            assert!(!name.is_empty());
        }
        assert_eq!(SCENES[0], (1, "Ocean"));
        assert_eq!(SCENES[7], (8, "Pastel colors"));
        assert_eq!(SCENES[8], (9, "Wake-up"));
        assert_eq!(SCENES[10], (11, "Warm white"));
        assert_eq!(SCENES[23], (24, "Jungle"));
        assert_eq!(SCENES[31], (32, "Steampunk"));
        let names: HashSet<_> = SCENES.iter().map(|(_, name)| *name).collect();
        assert_eq!(names.len(), 32);
    }

    #[test]
    fn extras_are_not_in_grid_but_have_names() {
        assert_eq!(scene_name(40), "Dim-to-warm");
        assert_eq!(scene_name(1000), "Rhythm");
        assert_eq!(scene_name(999), "desconocida");
    }
}
