use std::{collections::BTreeMap, io, str::FromStr};

/// PAL3A `DataScript/cg_obj.txt` archetypes, in native record order.
#[derive(Debug)]
pub struct GhostHuntCatalog {
    pub traps: Vec<GhostHuntTrap>,
    pub ghosts: Vec<GhostHuntGhost>,
}

#[derive(Debug)]
pub struct GhostHuntTrap {
    pub id: i32,
    pub kind: i32,
    pub name: String,
    pub price: i32,
    pub trigger: i32,
    pub radius: i32,
    pub value: i32,
    pub speed: f32,
    pub acceleration: f32,
    pub shelf: Option<String>,
    pub model: String,
    pub effect: i32,
    pub description: String,
}

#[derive(Debug)]
pub struct GhostHuntGhost {
    pub name: String,
    pub id: i32,
    pub kind: i32,
    pub hp: i32,
    pub attack: i32,
}

impl GhostHuntCatalog {
    /// Reads the already GBK-decoded `sec1` consumed by PAL3A at `0x519347`.
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut lines = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with(';') && !line.starts_with("//"));
        if !lines.any(|line| {
            marker(line).split_once(',').is_some_and(|(key, value)| {
                key.trim().eq_ignore_ascii_case("begin")
                    && value.trim().eq_ignore_ascii_case("sec1")
            })
        }) {
            return Err(invalid("missing sec1"));
        }

        let mut catalog = Self {
            traps: vec![],
            ghosts: vec![],
        };
        while let Some(line) = lines.next() {
            match marker(line).to_ascii_uppercase().as_str() {
                "CG_OBJ" => {
                    let fields = Fields::read(&mut lines, "CG_END")?;
                    catalog.traps.push(GhostHuntTrap {
                        id: fields.number("ID")?,
                        kind: fields.number("TYPE")?,
                        name: fields.required("NAME")?.into(),
                        price: fields.number("PRICE")?,
                        trigger: fields.number("TOUCH")?,
                        radius: fields.number("RADIUS")?,
                        value: fields.number("VALUE")?,
                        speed: fields.float("SPEED")?,
                        acceleration: fields.float("ACCELERATE")?,
                        shelf: fields.nonempty("SHELF").map(str::to_owned),
                        model: fields.required("MODEL")?.into(),
                        effect: if fields.nonempty("EFFECT").is_some() {
                            fields.number("EFFECT")?
                        } else {
                            0
                        },
                        description: fields.nonempty("REMARK").unwrap_or_default().into(),
                    });
                }
                "CG_GHOST_START" => {
                    let fields = Fields::read(&mut lines, "CG_GHOST_END")?;
                    catalog.ghosts.push(GhostHuntGhost {
                        name: fields.required("GHOST_NAME")?.into(),
                        id: fields.number("GHOST_ID")?,
                        kind: fields.number("GHOST_TYPE")?,
                        hp: fields.number("GHOST_HP")?,
                        attack: fields.number("GHOST_ATK")?,
                    });
                }
                "END" => return Ok(catalog),
                _ => {}
            }
        }
        Err(invalid("unterminated sec1"))
    }
}

struct Fields<'a>(BTreeMap<String, &'a str>);

impl<'a> Fields<'a> {
    fn read(lines: &mut impl Iterator<Item = &'a str>, end: &str) -> io::Result<Self> {
        let mut fields = BTreeMap::new();
        for line in lines {
            let tag = marker(line);
            if tag.eq_ignore_ascii_case(end) {
                return Ok(Self(fields));
            }
            if ["CG_OBJ", "CG_GHOST_START", "CG_END", "CG_GHOST_END", "END"]
                .iter()
                .any(|expected| tag.eq_ignore_ascii_case(expected))
            {
                break;
            }
            let (key, value) = line
                .split_once('$')
                .and_then(|(key, rest)| rest.split_once('&').map(|(value, _)| (key, value)))
                .ok_or_else(|| invalid("invalid $value& field"))?;
            fields.insert(key.trim().to_ascii_uppercase(), value.trim());
        }
        Err(invalid(format!("missing {end}")))
    }

    fn nonempty(&self, key: &str) -> Option<&'a str> {
        self.0.get(key).copied().filter(|value| !value.is_empty())
    }

    fn required(&self, key: &str) -> io::Result<&'a str> {
        self.nonempty(key)
            .ok_or_else(|| invalid(format!("missing {key}")))
    }

    fn number<T: FromStr>(&self, key: &str) -> io::Result<T> {
        self.required(key)?
            .parse()
            .map_err(|_| invalid(format!("invalid {key} number")))
    }

    fn float(&self, key: &str) -> io::Result<f32> {
        let value: f32 = self.number(key)?;
        if value.is_finite() {
            Ok(value)
        } else {
            Err(invalid(format!("non-finite {key}")))
        }
    }
}

fn marker(line: &str) -> &str {
    line.split(';').next().unwrap_or_default().trim()
}

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("CG_OBJ: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sec1_signed_stats_optional_effects_and_delimited_text() {
        let catalog = GhostHuntCatalog::parse(
            "Begin,ignored\nCG_OBJ\nend\n\
             Begin,sec1 ; definitions\nCG_OBJ\n\
             ID $12&\nTYPE $2&\nNAME $Test trap&\nPRICE $50&\nTOUCH $1&\n\
             RADIUS $6&\nVALUE $-9&\nSPEED $1.5&\nACCELERATE $0.2&\n\
             SHELF $&\nMODEL $test\\trap.pol&\nEFFECT $&\nREMARK $Left; then right& ; comment\n\
             CG_END\nCG_GHOST_START\nGHOST_NAME $test&\nGHOST_ID $45&\n\
             GHOST_TYPE $0&\nGHOST_HP $10&\nGHOST_ATK $-2&\nCG_GHOST_END\nend\n\
             Begin,another\nCG_OBJ\nend",
        )
        .unwrap();
        let [trap] = catalog.traps.as_slice() else {
            panic!("expected one trap");
        };
        assert_eq!((trap.id, trap.value, trap.effect), (12, -9, 0));
        assert_eq!(trap.shelf, None);
        assert_eq!(trap.model, "test\\trap.pol");
        assert_eq!(trap.description, "Left; then right");
        assert_eq!((trap.speed, trap.acceleration), (1.5, 0.2));
        let [ghost] = catalog.ghosts.as_slice() else {
            panic!("expected one ghost");
        };
        assert_eq!((ghost.id, ghost.hp, ghost.attack), (45, 10, -2));
    }

    #[test]
    fn rejects_incomplete_records_without_consuming_the_next_one() {
        let result = GhostHuntCatalog::parse(
            "Begin,sec1\nCG_OBJ\nID $1&\nCG_GHOST_START\nCG_GHOST_END\nend",
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
