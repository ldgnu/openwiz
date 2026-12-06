//! Resolución de referencias a luces y del target activo.

use anyhow::Result;

use crate::{
    coded,
    store::{Light, normalize_mac},
};

/// Target activo guardado en `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    All,
    Group(String),
    Light(usize),
}

/// Busca una luz por id, nombre (case-insensitive) o MAC.
pub fn resolve_light(lights: &[Light], reference: &str) -> Result<usize> {
    let reference = reference.trim();
    let mac = normalize_mac(reference);
    let matches: Vec<usize> = lights
        .iter()
        .enumerate()
        .filter(|(_, light)| {
            light.id.eq_ignore_ascii_case(reference)
                || light.name.eq_ignore_ascii_case(reference)
                || mac.as_ref().is_some_and(|mac| light.mac == *mac)
        })
        .map(|(index, _)| index)
        .collect();

    match matches.as_slice() {
        [] => Err(coded(
            2,
            format!("no encontré ninguna luz que coincida con «{reference}»"),
        )),
        [index] => Ok(*index),
        _ => {
            let names = matches
                .iter()
                .map(|index| lights[*index].name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(coded(
                2,
                format!("la referencia «{reference}» es ambigua: {names}"),
            ))
        }
    }
}

/// Interpreta `all`, `group:<g>` o una referencia normal.
pub fn parse_ref(lights: &[Light], reference: &str) -> Result<Target> {
    let reference = reference.trim();
    if reference.eq_ignore_ascii_case("all") {
        return Ok(Target::All);
    }
    if reference
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("group:"))
    {
        let group = reference[6..].trim();
        if group.is_empty() {
            return Err(coded(1, "el grupo no puede estar vacío"));
        }
        return Ok(Target::Group(group.to_string()));
    }
    resolve_light(lights, reference).map(Target::Light)
}

/// Igual que [`parse_ref`] pero exige que un grupo exista.
pub fn parse_valid_target(lights: &[Light], reference: &str) -> Result<Target> {
    let target = parse_ref(lights, reference)?;
    if let Target::Group(group) = &target
        && !group_exists(lights, group)
    {
        return Err(coded(2, format!("no hay luces en el grupo «{group}»")));
    }
    Ok(target)
}

pub fn group_exists(lights: &[Light], group: &str) -> bool {
    lights.iter().any(|light| {
        light
            .group
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case(group))
    })
}

/// Target activo a partir del string guardado en settings.
pub fn active_target(lights: &[Light], configured: &str) -> Result<Target> {
    parse_ref(lights, configured)
}

/// Índices sobre los que actúa un target. `all` y los grupos omiten las luces
/// ocultas; una luz referenciada explícitamente siempre funciona.
pub fn indices_for(lights: &[Light], target: &Target) -> Vec<usize> {
    match target {
        Target::All => lights
            .iter()
            .enumerate()
            .filter(|(_, light)| !light.hidden)
            .map(|(index, _)| index)
            .collect(),
        Target::Group(group) => lights
            .iter()
            .enumerate()
            .filter(|(_, light)| {
                !light.hidden
                    && light
                        .group
                        .as_deref()
                        .is_some_and(|value| value.eq_ignore_ascii_case(group))
            })
            .map(|(index, _)| index)
            .collect(),
        Target::Light(index) => vec![*index],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::slugify;

    fn light(name: &str, mac: &str) -> Light {
        Light {
            id: slugify(name),
            name: name.to_string(),
            mac: mac.to_string(),
            ..Default::default()
        }
    }

    fn lights() -> Vec<Light> {
        vec![
            Light {
                group: Some("sala".to_string()),
                ..light("Sala", "a8bb50fa61f0")
            },
            Light {
                group: Some("sala".to_string()),
                ..light("Lámpara", "a8bb50fa61f1")
            },
            Light {
                group: Some("cocina".to_string()),
                ..light("Cocina", "a8bb50fa61f2")
            },
        ]
    }

    #[test]
    fn resolves_by_id_name_and_mac() {
        let lights = lights();
        assert_eq!(resolve_light(&lights, "sala").unwrap(), 0);
        assert_eq!(resolve_light(&lights, "SALA").unwrap(), 0);
        assert_eq!(resolve_light(&lights, "lámpara").unwrap(), 1);
        assert_eq!(resolve_light(&lights, "A8:BB:50:FA:61:F1").unwrap(), 1);
    }

    #[test]
    fn missing_reference_is_exit_2() {
        let error = resolve_light(&lights(), "nope").unwrap_err();
        assert_eq!(crate::exit_code(&error), 2);
    }

    #[test]
    fn ambiguous_reference_is_exit_2() {
        let lights = vec![
            light("Sala", "a8bb50fa61f0"),
            Light {
                id: "sala-2".to_string(),
                ..light("Sala", "a8bb50fa61f1")
            },
        ];
        let error = resolve_light(&lights, "sala").unwrap_err();
        assert_eq!(crate::exit_code(&error), 2);
        assert!(error.to_string().contains("ambigua"));
    }

    #[test]
    fn parses_all_and_groups() {
        let lights = lights();
        assert_eq!(parse_ref(&lights, "all").unwrap(), Target::All);
        assert_eq!(parse_ref(&lights, "ALL").unwrap(), Target::All);
        assert_eq!(
            parse_ref(&lights, "Group:Sala").unwrap(),
            Target::Group("Sala".to_string())
        );
        assert!(parse_ref(&lights, "group:").is_err());
        assert!(parse_valid_target(&lights, "group:nope").is_err());
    }

    #[test]
    fn group_and_all_skip_hidden() {
        let mut lights = lights();
        lights[2].hidden = true;
        assert_eq!(indices_for(&lights, &Target::All), vec![0, 1]);
        assert_eq!(
            indices_for(&lights, &Target::Group("cocina".to_string())),
            Vec::<usize>::new()
        );
        assert_eq!(
            indices_for(&lights, &Target::Group("SALA".to_string())),
            vec![0, 1]
        );
        assert_eq!(indices_for(&lights, &Target::Light(2)), vec![2]);
    }

    #[test]
    fn active_target_can_be_an_id() {
        let lights = lights();
        assert_eq!(active_target(&lights, "cocina").unwrap(), Target::Light(2));
    }
}
