//! Package of a presentation of the CMED list, read from its description.
//!
//! The reading is pure: no I/O, no other catalog. It uses two reviewable tables
//! of `references/clinical_medicines.json` (container codes and unit words) and
//! never guesses: what the description does not say stays unread.

use std::collections::{HashMap, HashSet};

/// The closed set of units a package quantity is published in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Unit {
    Item,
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
    /// Every unit, so that a published name is read back without a second list.
    const ALL: [Self; 9] = [
        Self::Item,
        Self::Milliliter,
        Self::Liter,
        Self::Gram,
        Self::Milligram,
        Self::Kilogram,
        Self::Dose,
        Self::Actuation,
        Self::Jet,
    ];

    /// The unit as published (`unit` of a package).
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Item => "unidade",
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
        Self::ALL.into_iter().find(|unit| unit.as_str() == name)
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

/// Largest number of containers of a package that is still read.
const MAX_CONTAINERS: u64 = 100_000;
/// Largest number of significant digits of a quantity that is still read.
const MAX_DIGITS: usize = 12;
/// Most decimal places of a quantity that is still read (without the zeros at the
/// end): the shortest `f64` of a smaller number would be written in scientific
/// notation (`1e-7`), which no reader of this catalog expects. The real ones have 3.
const MAX_DECIMALS: u8 = 6;
/// A total below this fits a JSON number (an `f64`) without rounding: 10^15.
const MAX_TOTAL: u64 = 1_000_000_000_000_000;

/// A decimal number kept exact: `mantissa / 10^scale`, without trailing zeros.
/// Quantities are read and multiplied in this form, never as floating point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Quantity {
    mantissa: u64,
    scale: u8,
}

impl Quantity {
    fn new(mut mantissa: u64, mut scale: u8) -> Self {
        while scale > 0 && mantissa.is_multiple_of(10) {
            mantissa /= 10;
            scale -= 1;
        }
        Self { mantissa, scale }
    }

    /// Reads `12` or `0,5` (digits, optionally a comma and digits).
    fn parse(text: &str) -> Result<Self, Unread> {
        let (whole, fraction) = text.split_once(',').unwrap_or((text, ""));
        let whole = whole.trim_start_matches('0');
        if whole.len() + fraction.len() > MAX_DIGITS {
            return Err(Unread::Overflow);
        }
        let digits = format!("{whole}{fraction}");
        let mantissa = if digits.is_empty() {
            0
        } else {
            digits.parse::<u64>().map_err(|_| Unread::Overflow)?
        };
        let quantity = Self::new(mantissa, fraction.len() as u8);
        // Below 0,00001 the shortest `f64` is written as `1e-6` as well, so those six
        // places are out too.
        if quantity.scale > MAX_DECIMALS
            || (quantity.scale == MAX_DECIMALS && quantity.mantissa < 10)
        {
            return Err(Unread::Overflow);
        }
        Ok(quantity)
    }

    fn is_zero(self) -> bool {
        self.mantissa == 0
    }

    fn is_one(self) -> bool {
        self.mantissa == 1 && self.scale == 0
    }

    /// The number as the source writes it: a comma and no trailing zeros (`0,5`, `30`).
    pub(crate) fn text(self) -> String {
        if self.scale == 0 {
            return self.mantissa.to_string();
        }
        let digits = format!(
            "{:0>width$}",
            self.mantissa,
            width = self.scale as usize + 1
        );
        let (whole, fraction) = digits.split_at(digits.len() - self.scale as usize);
        format!("{whole},{fraction}")
    }

    /// The JSON number: an integer when there is no fraction, otherwise the
    /// shortest `f64` that gives the decimal back.
    pub(crate) fn to_json(self) -> serde_json::Value {
        if self.scale == 0 {
            return self.mantissa.into();
        }
        // At most 12 digits and 6 places: always a finite decimal, so a failure here
        // would be a bug of the reader, not data, and must not become a silent `null`.
        self.text()
            .replace(',', ".")
            .parse::<f64>()
            .map(serde_json::Value::from)
            .expect("a quantity read by the reader is a finite decimal")
    }

    /// The mantissa as if the scale were `scale` (at least the own scale).
    fn scaled(self, scale: u8) -> u128 {
        u128::from(self.mantissa) * 10u128.pow(u32::from(scale - self.scale))
    }
}

impl Ord for Quantity {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let scale = self.scale.max(other.scale);
        self.scaled(scale).cmp(&other.scaled(scale))
    }
}

impl PartialOrd for Quantity {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// What the description says about the package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reading {
    /// Number of containers (`CT 4 FA` is 4; no count is 1).
    pub(crate) containers: u32,
    /// Quantity per container, in `unit`.
    pub(crate) quantity: Quantity,
    pub(crate) unit: Unit,
}

impl Reading {
    /// `containers x quantity`, in the same unit.
    pub(crate) fn total(&self) -> Quantity {
        Quantity::new(
            self.quantity.mantissa * u64::from(self.containers),
            self.quantity.scale,
        )
    }

    /// The reading as the package publishes it: in units the package is its
    /// total, so `CT 2 BL X 15` and `CT BL X 30` are the same one container of 30.
    pub(crate) fn canonical(&self) -> Self {
        if self.unit == Unit::Item {
            Self {
                containers: 1,
                quantity: self.total(),
                unit: self.unit,
            }
        } else {
            *self
        }
    }

    /// Identity of the package inside a dose: the total in units (`30UN`), and
    /// containers times quantity in the other units (`4X0,5ML`).
    pub(crate) fn key(&self) -> String {
        if self.unit == Unit::Item {
            format!("{}UN", self.total().text())
        } else {
            format!(
                "{}X{}{}",
                self.containers,
                self.quantity.text(),
                self.unit.as_str().to_uppercase()
            )
        }
    }

    /// Text for the screen: `30 unidades`, `0,5 mL`, `4 × 0,5 mL`.
    pub(crate) fn label(&self) -> String {
        if self.unit == Unit::Item {
            let total = self.total();
            return format!(
                "{} {}",
                total.text(),
                if total.is_one() {
                    "unidade"
                } else {
                    "unidades"
                }
            );
        }
        let unit = match self.unit {
            Unit::Dose | Unit::Actuation | Unit::Jet if !self.quantity.is_one() => {
                format!("{}s", self.unit.as_str())
            }
            unit => unit.as_str().to_string(),
        };
        if self.containers == 1 {
            format!("{} {unit}", self.quantity.text())
        } else {
            format!("{} × {} {unit}", self.containers, self.quantity.text())
        }
    }
}

/// Why a description gives no package number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    /// No `CT`/`CX` and no known container.
    NoPackaging,
    /// A package without a readable quantity.
    NoNumber,
    /// A kit (`X 28 + 14`): the parts are not summed.
    Kit,
    /// A count or quantity beyond the limits.
    Overflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token<'a> {
    /// Digits, with a comma and more digits when it is a decimal.
    Number(&'a str),
    Word(&'a str),
    Symbol(char),
}

impl Token<'_> {
    fn is_number(&self) -> bool {
        matches!(self, Self::Number(_))
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self, Self::Word(text) if *text == word)
    }

    fn is_container(&self, rules: &PackageRules) -> bool {
        matches!(self, Self::Word(text) if rules.is_container(text))
    }
}

/// Splits an upper-case description into numbers, words and symbols in one
/// pass: `20ML` is `20`, `ML`; spaces (the no-break space too) only separate.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut position = 0;
    while position < text.len() {
        let rest = &text[position..];
        let first = rest.chars().next().unwrap_or(' ');
        if first.is_whitespace() {
            position += first.len_utf8();
        } else if first.is_ascii_digit() {
            let mut end = position;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end + 1 < bytes.len() && bytes[end] == b',' && bytes[end + 1].is_ascii_digit() {
                end += 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
            }
            tokens.push(Token::Number(&text[position..end]));
            position = end;
        } else if first.is_alphabetic() {
            let length = rest
                .find(|character: char| !character.is_alphabetic())
                .unwrap_or(rest.len());
            tokens.push(Token::Word(&rest[..length]));
            position += length;
        } else {
            tokens.push(Token::Symbol(first));
            position += first.len_utf8();
        }
    }
    tokens
}

/// A count of containers (`CT 4 FA`): a whole number up to the limit.
fn count(text: &str) -> Result<u64, Unread> {
    let digits = text.trim_start_matches('0');
    if digits.len() > 6 {
        return Err(Unread::Overflow);
    }
    Ok(digits.parse::<u64>().unwrap_or(0))
}

fn multiply(containers: u64, factor: u64) -> Result<u64, Unread> {
    let product = containers * factor;
    if product > MAX_CONTAINERS {
        Err(Unread::Overflow)
    } else {
        Ok(product)
    }
}

fn finish(containers: u64, quantity: Quantity, unit: Unit) -> Result<Reading, Unread> {
    // `X n` without a unit word counts units, and a fraction of a unit is not a count
    // (`X 4,5` of an ointment is grams that the description does not name).
    if containers == 0 || quantity.is_zero() || (unit == Unit::Item && quantity.scale != 0) {
        return Err(Unread::NoNumber);
    }
    if containers * quantity.mantissa >= MAX_TOTAL {
        return Err(Unread::Overflow);
    }
    Ok(Reading {
        containers: containers as u32,
        quantity,
        unit,
    })
}

/// Reads the package of a description of the CMED list.
///
/// The reading starts at the first `CT`/`CX` (else at the first container
/// code, with the number just before it, if any) and stops at the first `+`: what
/// follows is an accessory, a diluent or the rest of a kit.
/// - `n` before a container (`CT 4 FA`, `CT 2 X SER`) or `X n` before one
///   (`CT X 3 CAR`) multiplies the containers.
/// - `X n <unit word>` is the quantity per container and ends the reading;
///   `X n` at the end (or before `(`) is `n` units, when `n` is whole.
/// - `X n` before an unknown word counts nothing.
/// - Without `X n`, an explicit container count with no other number after it
///   (`CX 25 FA`) is that many units.
///
/// Everything else is unread, never guessed.
pub(crate) fn read(description: &str, rules: &PackageRules) -> Result<Reading, Unread> {
    let upper = description.to_uppercase();
    let all = tokens(&upper);
    let start = match all
        .iter()
        .position(|token| token.is_word("CT") || token.is_word("CX"))
    {
        Some(position) => position,
        None => match all.iter().position(|token| token.is_container(rules)) {
            // Without `CT`/`CX`, a count just before the first container belongs to it.
            Some(position)
                if position > 0
                    && matches!(all[position - 1], Token::Number(text) if !text.contains(',')) =>
            {
                position - 1
            }
            Some(position) => position,
            None => return Err(Unread::NoPackaging),
        },
    };
    let end = all[start..]
        .iter()
        .position(|token| *token == Token::Symbol('+'))
        .map_or(all.len(), |offset| start + offset);
    let segment = &all[start..end];

    let mut containers: u64 = 1;
    let mut explicit = false;
    let mut index = 0;
    while index < segment.len() {
        let token = segment[index];
        if let (true, Some(Token::Number(number))) = (token.is_word("X"), segment.get(index + 1)) {
            match segment.get(index + 2) {
                next @ (None | Some(Token::Symbol('('))) => {
                    if next.is_none() && all.get(end + 1).is_some_and(Token::is_number) {
                        return Err(Unread::Kit);
                    }
                    return finish(containers, Quantity::parse(number)?, Unit::Item);
                }
                Some(Token::Word(word)) if rules.unit(word).is_some() => {
                    let unit = rules.unit(word).unwrap_or(Unit::Item);
                    return finish(containers, Quantity::parse(number)?, unit);
                }
                Some(next) if next.is_container(rules) && !number.contains(',') => {
                    containers = multiply(containers, count(number)?)?;
                    explicit = true;
                }
                // An unknown word: neither a quantity nor a container.
                Some(_) => {}
            }
            index += 2;
            continue;
        }
        if let Token::Number(number) = token
            && !number.contains(',')
            && let Some(next) = segment.get(index + 1)
            && (next.is_container(rules)
                || (next.is_word("X")
                    && segment
                        .get(index + 2)
                        .is_some_and(|t| t.is_container(rules))))
        {
            containers = multiply(containers, count(number)?)?;
            explicit = true;
        }
        index += 1;
    }
    if explicit {
        // The last count of containers; any number after it (even after the `+`)
        // may be a quantity, and the reading does not guess.
        let last = segment
            .iter()
            .enumerate()
            .rev()
            .find_map(|(position, token)| {
                let counts = token.is_number()
                    && segment
                        .get(position + 1)
                        .is_some_and(|next| next.is_word("X") || next.is_container(rules));
                counts.then_some(position)
            });
        if let Some(last) = last
            && !all[start + last + 1..].iter().any(Token::is_number)
        {
            return finish(containers, Quantity::new(1, 0), Unit::Item);
        }
    }
    Err(Unread::NoNumber)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clinical::load_rules;
    use std::path::Path;

    fn read_text(description: &str) -> Result<(u32, String, &'static str, String, String), Unread> {
        let rules = load_rules(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        read(description, rules.packages()).map(|reading| {
            (
                reading.containers,
                reading.quantity.text(),
                reading.unit.as_str(),
                reading.key(),
                reading.label(),
            )
        })
    }

    fn ok(
        containers: u32,
        quantity: &str,
        unit: &'static str,
        key: &str,
        label: &str,
    ) -> Result<(u32, String, &'static str, String, String), Unread> {
        Ok((containers, quantity.into(), unit, key.into(), label.into()))
    }

    #[test]
    fn real_descriptions_are_read_into_containers_quantity_and_unit() {
        let table = [
            (
                "2 MG COM CT BL AL PLAS PVDC OPC X 30",
                ok(1, "30", "unidade", "30UN", "30 unidades"),
            ),
            (
                "500 MG CAP DURA CT 2 BL AL PLAS PVC TRANS X 15",
                ok(2, "15", "unidade", "30UN", "30 unidades"),
            ),
            (
                "5 MG/ML SOL INJ SC CT 4 SER PREENC VD TRANS X 0,5 ML + 4 CAN APLIC",
                ok(4, "0,5", "mL", "4X0,5ML", "4 × 0,5 mL"),
            ),
            (
                "5 MG/ML SOL INJ SC CT FA VD TRANS X 0,5 ML",
                ok(1, "0,5", "mL", "1X0,5ML", "0,5 mL"),
            ),
            (
                "2,5 MG/ML SOL OR CX 50 FR GOT PLAS OPC X 20 ML",
                ok(50, "20", "mL", "50X20ML", "50 × 20 mL"),
            ),
            (
                "5,0 MG/ML SOL INJ IT CX 10 EST X 03 AMP VD TRANS X 4 ML",
                ok(30, "4", "mL", "30X4ML", "30 × 4 mL"),
            ),
            (
                "2 MG/ML SOL INJ PERI/INF CT 5 ENVOL 5 AMP PLAS X 20 ML",
                ok(25, "20", "mL", "25X20ML", "25 × 20 mL"),
            ),
            (
                "100 U/ML + 3,6 MG/ML SOL INJ CT X 3 CAR VD TRANS X 3 ML + 3 SIST APLIC PLAS",
                ok(3, "3", "mL", "3X3ML", "3 × 3 mL"),
            ),
            (
                "50 MG/ML SOL INJ IV CX BOLS PLAS (168 X 98 MM) PVC TRANS SIST FECH X 250 ML",
                ok(1, "250", "mL", "1X250ML", "250 mL"),
            ),
            (
                "1 G PO INJ CX 25 FA VD INC",
                ok(25, "1", "unidade", "25UN", "25 unidades"),
            ),
            (
                "100 MG PO LIOF SOL INFUS IV CT FA VD AMB",
                Err(Unread::NoNumber),
            ),
            (
                "1000 MG PO SOL INJ IM CT FA VD I TRANS + 10 MG/ML DIL AMP VD TRANS X 3,5 ML",
                Err(Unread::NoNumber),
            ),
            (
                "3,0 MG PAS DURA CT 3 STRIP PAP/ALX 4 (SABOR LARANJA)",
                Err(Unread::NoNumber),
            ),
            ("10 MG COM CT BL AL AL X 28 +14 + 42", Err(Unread::Kit)),
            (
                "(15 + 3) MG COM REV CT BL AL PLAS PVC TRANS X 24 + 4 PLACEBOS",
                Err(Unread::Kit),
            ),
            (
                "90 MG/ML SOL INJ SC CT 1 SER PREENCH VD TRANS DISP SEGURANÇA X 0 ,5 ML",
                Err(Unread::NoNumber),
            ),
            (
                "100 MCG/DOS SUS NAS CT FR PLAS AMB VALV DOSIM X 120 DOS",
                ok(1, "120", "dose", "1X120DOSE", "120 doses"),
            ),
            (
                "20 MG COM REV CT BL AL PLAS PVC TRANS X 60 EMB FRAC",
                ok(1, "60", "unidade", "60UN", "60 unidades"),
            ),
            (
                "160 MG/ML SOL INJ CT 4 CANETAS PREENC X 1 ML",
                ok(4, "1", "mL", "4X1ML", "4 × 1 mL"),
            ),
            (
                "100 MG COM CT 3 ENV AL + POLIET X 10",
                Err(Unread::NoNumber),
            ),
            (
                "2,5 MG/ML SOL OR CT FR VD AMB CGT X 20ML",
                ok(1, "20", "mL", "1X20ML", "20 mL"),
            ),
            (
                "0,5 MG COM\u{a0}CX  BL AL PLAS TRANS   X\u{a0}200",
                ok(1, "200", "unidade", "200UN", "200 unidades"),
            ),
            (
                "80 MG/ML SOL DIL INFUS CT FA VD TRANS X 10",
                ok(1, "10", "unidade", "10UN", "10 unidades"),
            ),
            (
                "25 MG COM CT BL AL PLAS TRANS X 500 (EMB HOSP)",
                ok(1, "500", "unidade", "500UN", "500 unidades"),
            ),
            // A number just before `CT`/`CX` is not its count; only before a container code it is.
            (
                "2 MG COM REV X 11 + (2 + 1) MG COM REV X 10 CT BL AL PLAS PVC TRANS",
                Err(Unread::NoNumber),
            ),
            (
                "150 MG PO LIOF SUS INJ SC 5 CT FA VD TRANS",
                Err(Unread::NoNumber),
            ),
            (
                "5 MG/ML SOL INJ 10 AMP X 2 ML",
                ok(10, "2", "mL", "10X2ML", "10 × 2 mL"),
            ),
            // `X n` without a unit word counts units: a fraction of a unit is not a count.
            ("30 MG/G POM OFT CT BG AL X 4,5", Err(Unread::NoNumber)),
            (
                "40 MG SOL INJ CT BL PLAS X 2 SER VD PREENCH C/ AGU X 0,4",
                Err(Unread::NoNumber),
            ),
            ("CTBL X 10", Err(Unread::NoPackaging)),
            ("20 MG COM X 10", Err(Unread::NoPackaging)),
        ];
        for (description, expected) in table {
            assert_eq!(read_text(description), expected, "{description}");
        }
    }

    #[test]
    fn counts_beyond_the_limits_and_zeros_are_unread() {
        assert_eq!(read_text("1 G PO INJ CX 999999 FA"), Err(Unread::Overflow));
        assert_eq!(
            read_text("1 G PO INJ CX 100001 FA X 1 ML"),
            Err(Unread::Overflow)
        );
        assert_eq!(
            read_text("1 G PO INJ CT FA X 1234567890123"),
            Err(Unread::Overflow)
        );
        assert_eq!(
            read_text("1 G PO INJ CT FA X 0,0000000000001 ML"),
            Err(Unread::Overflow)
        );
        assert_eq!(read_text("CT 0 FA X 1 ML"), Err(Unread::NoNumber));
        assert_eq!(read_text("CT FA X 0 ML"), Err(Unread::NoNumber));
        assert_eq!(read_text("CT FA X 0"), Err(Unread::NoNumber));
        // The largest count and quantity that still read.
        assert!(read_text("CT 100000 FA X 999999999 ML").is_ok());
    }

    #[test]
    fn a_quantity_with_more_than_six_decimal_places_is_unread_and_no_json_number_is_scientific() {
        // Seven places: no number (a JSON number would come out as `1e-7`).
        assert_eq!(read_text("SOL CT FA X 0,0000001 ML"), Err(Unread::Overflow));
        assert_eq!(read_text("SOL CT FA X 0,1234567 ML"), Err(Unread::Overflow));
        // Zeros at the end are not places: `0,5000000` is `0,5`.
        assert_eq!(
            read_text("SOL CT FA X 0,5000000 ML"),
            ok(1, "0,5", "mL", "1X0,5ML", "0,5 mL")
        );
        // Below 0,00001 the JSON number would be `1e-6`: unread as well.
        assert_eq!(read_text("SOL CT FA X 0,000001 ML"), Err(Unread::Overflow));
        assert_eq!(read_text("SOL CT FA X 0,000009 ML"), Err(Unread::Overflow));
        // Up to six places read, and the JSON number is written in plain decimal
        // notation, the smallest one included.
        let rules = load_rules(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        for (description, json) in [
            ("SOL CT FA X 0,123456 ML", "0.123456"),
            ("SOL CT FA X 0,000012 ML", "0.000012"),
            ("SOL CT FA X 0,00001 ML", "0.00001"),
        ] {
            let reading = read(description, rules.packages()).unwrap();
            let text = reading.quantity.to_json().to_string();
            assert_eq!(text, json, "{description}");
            assert!(!text.contains('e'), "{description}: {text}");
            assert!(!reading.total().to_json().to_string().contains('e'));
        }
    }

    #[test]
    fn key_and_label_use_a_comma_and_no_trailing_zeros() {
        assert_eq!(
            read_text("SOL CT 2 FA X 0,50 ML"),
            ok(2, "0,5", "mL", "2X0,5ML", "2 × 0,5 mL")
        );
        assert_eq!(
            read_text("SOL CT FA X 1,0 ML"),
            ok(1, "1", "mL", "1X1ML", "1 mL")
        );
        assert_eq!(
            read_text("SOL CT FR X 2,50 L"),
            ok(1, "2,5", "L", "1X2,5L", "2,5 L")
        );
        // Plural only when the quantity is not one.
        assert_eq!(
            read_text("SPRAY CT FR X 1 DOSE"),
            ok(1, "1", "dose", "1X1DOSE", "1 dose")
        );
        assert_eq!(
            read_text("SPRAY CT FR X 60 ACIONAMENTOS"),
            ok(1, "60", "acionamento", "1X60ACIONAMENTO", "60 acionamentos")
        );
        assert_eq!(
            read_text("SPRAY CT FR X 2 JATOS"),
            ok(1, "2", "jato", "1X2JATO", "2 jatos")
        );
        assert_eq!(
            read_text("COM CT BL X 1"),
            ok(1, "1", "unidade", "1UN", "1 unidade")
        );
        // A fraction of a unit total is exact (0,1 x 3, not 0,30000000000000004).
        assert_eq!(
            read_text("SOL CT 3 FA X 0,1 ML").map(|(_, _, _, key, _)| key),
            Ok("3X0,1ML".into())
        );
        assert_eq!(
            read(
                "SOL CT 3 FA X 0,1 ML",
                load_rules(Path::new(env!("CARGO_MANIFEST_DIR")))
                    .unwrap()
                    .packages()
            )
            .unwrap()
            .total()
            .text(),
            "0,3"
        );
    }

    #[test]
    fn whole_quantities_are_json_integers_and_fractions_are_shortest_decimals() {
        let rules = load_rules(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let reading = read("COM CT BL X 30", rules.packages()).unwrap();
        assert_eq!(reading.quantity.to_json().to_string(), "30");
        assert_eq!(reading.total().to_json().to_string(), "30");
        let reading = read("SOL CT 1 SER X 0,283 ML", rules.packages()).unwrap();
        assert_eq!(reading.quantity.to_json().to_string(), "0.283");
        let reading = read("SOL CT 4 FA X 0,5 ML", rules.packages()).unwrap();
        assert_eq!(reading.quantity.to_json().to_string(), "0.5");
        assert_eq!(reading.total().to_json().to_string(), "2");
    }

    #[test]
    fn every_readable_quantity_is_a_json_number_and_every_unit_reads_back_its_name() {
        for scale in 0..=MAX_DECIMALS {
            for mantissa in [10, 123_456, 999_999_999_999] {
                let quantity = Quantity::new(mantissa, scale);
                assert!(quantity.to_json().is_number(), "{mantissa} / 10^{scale}");
            }
        }
        for unit in Unit::ALL {
            assert_eq!(Unit::parse(unit.as_str()), Some(unit));
        }
        assert_eq!(Unit::parse("litro"), None);
    }

    #[test]
    fn reading_is_linear_in_the_length_of_the_description() {
        let rules = load_rules(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let time = |repeats: usize| {
            let description = format!("COM CT BL {}", "X 5 ZZ ".repeat(repeats));
            let start = std::time::Instant::now();
            for _ in 0..20 {
                let _ = read(&description, rules.packages());
            }
            start.elapsed()
        };
        let small = time(500);
        let large = time(4_000);
        // 8 times the input: a quadratic reading would take 64 times as long.
        assert!(
            large.as_secs_f64() < small.as_secs_f64().max(0.001) * 24.0,
            "{small:?} for 500 and {large:?} for 4000"
        );
    }
}
