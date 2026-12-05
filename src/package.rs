//! Package of a presentation of the CMED list, read from its description.
//!
//! The reading is pure: no I/O, no other catalog. It uses two reviewable tables
//! of `references/clinical_medicines.json` (container codes and unit words) and
//! never guesses: what the description does not say stays unread.

use std::collections::{HashMap, HashSet};

/// The closed set of units a package quantity is published in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Unit {
    Unit,
    Milliliter,
    Liter,
    Gram,
    Milligram,
    Kilogram,
    Dose,
    Actuation,
    Jet,
}

impl Unit {
    /// The unit as published (`unit` of a package).
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Unit => "unidade",
            Self::Milliliter => "mL",
            Self::Liter => "L",
            Self::Gram => "g",
            Self::Milligram => "mg",
            Self::Kilogram => "kg",
            Self::Dose => "dose",
            Self::Actuation => "acionamento",
            Self::Jet => "jato",
        }
    }

    /// Reads a published unit name; `None` outside the closed set.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        [
            Self::Unit,
            Self::Milliliter,
            Self::Liter,
            Self::Gram,
            Self::Milligram,
            Self::Kilogram,
            Self::Dose,
            Self::Actuation,
            Self::Jet,
        ]
        .into_iter()
        .find(|unit| unit.as_str() == name)
    }
}

/// Container codes and unit words, as loaded from the reviewable tables.
#[derive(Debug, Default)]
pub(crate) struct PackageRules {
    containers: HashSet<String>,
    units: HashMap<String, Unit>,
}

impl PackageRules {
    /// Builds the tables, refusing a repeated code and a code that is both a
    /// container and a unit word (the reading could not tell what it means).
    pub(crate) fn new(
        containers: Vec<String>,
        units: Vec<(String, String)>,
    ) -> Result<Self, String> {
        let mut rules = Self::default();
        for code in containers {
            if !rules.containers.insert(code.clone()) {
                return Err(format!("`package_containers`: código repetido `{code}`"));
            }
        }
        for (code, name) in units {
            let unit = Unit::parse(&name).ok_or_else(|| {
                format!(
                    "`package_units`: unidade `{name}` fora do conjunto fechado (código `{code}`)"
                )
            })?;
            if rules.containers.contains(&code) {
                return Err(format!(
                    "`package_units`: o código `{code}` já é um recipiente em `package_containers`"
                ));
            }
            if rules.units.insert(code.clone(), unit).is_some() {
                return Err(format!("`package_units`: código repetido `{code}`"));
            }
        }
        Ok(rules)
    }

    pub(crate) fn is_container(&self, token: &str) -> bool {
        self.containers.contains(token)
    }

    pub(crate) fn unit(&self, token: &str) -> Option<Unit> {
        self.units.get(token).copied()
    }
}
