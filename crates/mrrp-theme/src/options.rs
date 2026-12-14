//! A theme's options: the `in` and `in-out` properties of its `Greeter`
//! (docs/themes.md, "Options"). The compiled theme says which there are and
//! what they can be, so there is no second list of them.

use std::path::Path;

use mrrp_core::config::{Loose, nearest};
use slint::{Brush, Color, Image, Model, ModelRc, VecModel};
use slint_interpreter::{ComponentDefinition, ComponentInstance, SetPropertyError, Struct, Value, ValueType};

/// What Mrrp sets itself, on every monitor.
pub(crate) const PRIMARY: &str = "primary";

/// An option, for people.
#[derive(Debug, Clone, PartialEq)]
pub struct Described {
    pub name: String,
    /// What to write in `mrrp.toml`: "a string".
    pub kind: &'static str,
    /// What it is now, as in `mrrp.toml`.
    pub value: String,
}

/// Why an option stays as it is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// There is none of that name, or it is not for `mrrp.toml` to set.
    Unknown(String),
    Wrong(String),
}

/// Loads the picture that a text names.
pub(crate) type Load<'a> = &'a mut dyn FnMut(&str) -> Result<Image, String>;

/// Sets one option.
pub(crate) fn set(
    (definition, instance): (&ComponentDefinition, &ComponentInstance),
    name: &str,
    value: &Loose,
    load: Load<'_>,
) -> Result<(), Refused> {
    let unknown = |why: String| Err(Refused::Unknown(why));
    if name == PRIMARY {
        return unknown("Mrrp itself says which monitor is the primary one".to_owned());
    }
    let Ok(now) = instance.get_property(name) else {
        let names: Vec<String> = definition.properties().map(|(name, _)| name).filter(|name| name != PRIMARY).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let meant = nearest(name, &names).map(|name| format!(", did you mean {name}?")).unwrap_or_default();
        return unknown(format!("the theme has no option called {name}{meant}"));
    };
    let put = |value| match instance.set_property(name, value) {
        Err(SetPropertyError::AccessDenied) => unknown(format!("{name} is what the theme says, and no option")),
        result => result.map_err(|e| Refused::Wrong(format!("this does not fit: {e}"))),
    };
    // What a text in an empty list is meant to be can only be tried, with
    // something that is certainly right.
    let mut guesses = [Guess::Text, Guess::Colour, Guess::Image].into_iter();
    let guess = loop {
        let Some(guess) = guesses.next() else { return Err(Refused::Wrong("this does not fit".to_owned())) };
        let mut nothing = |_: &str| Ok(Image::default());
        let mut reading = Reading { guess, is_trial: true, has_guessed: false, load: &mut nothing };
        let trial = convert(value, Some(&now), &mut reading).map_err(Refused::Wrong)?;
        if !reading.has_guessed || instance.set_property(name, trial).is_ok() {
            break guess;
        }
    };
    let mut reading = Reading { guess, is_trial: false, has_guessed: false, load };
    match convert(value, Some(&now), &mut reading) {
        Ok(value) => put(value),
        Err(e) => {
            if reading.has_guessed {
                // It is as it was in the trial.
                let _ = instance.set_property(name, now);
            }
            Err(Refused::Wrong(e))
        }
    }
}

/// What to make of a text if nothing says what it should be.
#[derive(Debug, Clone, Copy)]
enum Guess {
    Text,
    Colour,
    Image,
}

struct Reading<'a, 'b> {
    guess: Guess,
    /// Only the types matter.
    is_trial: bool,
    has_guessed: bool,
    load: &'a mut (dyn FnMut(&str) -> Result<Image, String> + 'b),
}

/// The value for something that has the value `now`.
fn convert(value: &Loose, now: Option<&Value>, reading: &mut Reading<'_, '_>) -> Result<Value, String> {
    let wrong = |wanted: &str| Err(format!("expected {wanted}, not {}", value.kind()));
    match (now, value) {
        (Some(Value::Number(_)) | None, Loose::Number(number)) => Ok(Value::Number(*number)),
        (Some(Value::Bool(_)) | None, Loose::Truth(truth)) => Ok(Value::Bool(*truth)),
        (Some(Value::String(_)), Loose::Text(text)) => Ok(Value::String(text.into())),
        (Some(Value::Brush(_)), Loose::Text(text)) => colour(text, reading),
        (Some(Value::Image(_)), Loose::Text(text)) => picture(text, reading),
        (None, Loose::Text(text)) => {
            reading.has_guessed = true;
            match reading.guess {
                Guess::Text => Ok(Value::String(text.into())),
                Guess::Colour => colour(text, reading),
                Guess::Image => picture(text, reading),
            }
        }
        (Some(Value::Struct(now)), Loose::Table(fields)) => {
            // What is not mentioned stays as it is.
            let mut structure = now.clone();
            for (name, value) in fields {
                let Some(now) = now.get_field(name) else {
                    let mut names: Vec<&str> = now.iter().map(|(name, _)| name).collect();
                    names.sort_unstable();
                    return Err(format!("expected some of {}, not {name}", names.join(", ")));
                };
                let value = convert(value, Some(now), reading).map_err(|e| format!("{name}: {e}"))?;
                structure.set_field(name.clone(), value);
            }
            Ok(Value::Struct(structure))
        }
        (None, Loose::Table(fields)) => {
            let fields = fields.iter().map(|(name, value)| Ok((name.clone(), convert(value, None, reading)?)));
            Ok(Value::Struct(fields.collect::<Result<Struct, String>>()?))
        }
        (Some(Value::Model(now)), Loose::List(items)) => list(items, now.row_data(0).as_ref(), reading),
        (None, Loose::List(items)) => list(items, None, reading),
        (Some(now), _) => match written(now) {
            Some((wanted, _)) => wrong(wanted),
            None => Err("this option cannot be set from a file".to_owned()),
        },
    }
}

fn list(items: &[Loose], like: Option<&Value>, reading: &mut Reading<'_, '_>) -> Result<Value, String> {
    let items = items.iter().map(|item| convert(item, like, reading)).collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Model(ModelRc::new(VecModel::from(items))))
}

fn picture(text: &str, reading: &mut Reading<'_, '_>) -> Result<Value, String> {
    // No picture at all is a picture too.
    if text.is_empty() { Ok(Value::Image(Image::default())) } else { (reading.load)(text).map(Value::Image) }
}

fn colour(text: &str, reading: &Reading<'_, '_>) -> Result<Value, String> {
    if reading.is_trial {
        return Ok(Value::Brush(Brush::default()));
    }
    let parse = || {
        let digits = text.strip_prefix('#').filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))?;
        let long = match digits.len() {
            3 | 4 => digits.chars().flat_map(|digit| [digit, digit]).collect(),
            6 | 8 => digits.to_owned(),
            _ => return None,
        };
        let part = |at: usize| long.get(at..at + 2).and_then(|part| u8::from_str_radix(part, 16).ok());
        Some(Color::from_argb_u8(part(6).unwrap_or(u8::MAX), part(0)?, part(2)?, part(4)?))
    };
    let colour = parse().ok_or_else(|| format!("expected a colour such as \"#89b4fa\", not {text:?}"))?;
    Ok(Value::Brush(Brush::SolidColor(colour)))
}

/// What a value is for people, and how to write it. None if it is nothing
/// that a file could have.
fn written(value: &Value) -> Option<(&'static str, String)> {
    let quoted = mrrp_core::config::quoted;
    Some(match value {
        Value::Number(number) => ("a number", (*number as f32).to_string()),
        Value::String(text) => ("a string", quoted(text)),
        Value::Bool(truth) => ("true or false", truth.to_string()),
        Value::Brush(brush) => {
            let colour = brush.color();
            let (red, green, blue, alpha) = (colour.red(), colour.green(), colour.blue(), colour.alpha());
            let alpha = if alpha == u8::MAX { String::new() } else { format!("{alpha:02x}") };
            ("a colour", format!("\"#{red:02x}{green:02x}{blue:02x}{alpha}\""))
        }
        Value::Image(image) => {
            let path = image.path().and_then(Path::to_str).unwrap_or_default();
            ("the path of an image", quoted(path))
        }
        Value::Struct(structure) => {
            let mut fields: Vec<String> = structure
                .iter()
                .map(|(name, value)| Some(format!("{name} = {}", written(value)?.1)))
                .collect::<Option<_>>()?;
            fields.sort();
            ("a table", format!("{{ {} }}", fields.join(", ")))
        }
        Value::Model(model) => {
            let items: Vec<String> = model.iter().map(|item| Some(written(&item)?.1)).collect::<Option<_>>()?;
            ("a list", format!("[{}]", items.join(", ")))
        }
        _ => return None,
    })
}

/// Every option there is, in the order of the theme's file. `instance` is
/// of no use afterwards: what depends on an option is cut off from it.
pub(crate) fn describe(definition: &ComponentDefinition, instance: &ComponentInstance) -> Vec<Described> {
    let is_option = |name: &str, kind: ValueType| {
        // A type that no file could have.
        name != PRIMARY && !matches!(kind, ValueType::Void | ValueType::Other)
    };
    // All of them first: to set one could change another.
    let now: Vec<(String, Value)> = definition
        .properties()
        .filter(|(name, kind)| is_option(name, *kind))
        .filter_map(|(name, _)| instance.get_property(&name).ok().map(|value| (name, value)))
        .collect();
    let mut described = Vec::new();
    for (name, value) in now {
        if let Some((kind, text)) = written(&value)
            && instance.set_property(&name, value).is_ok()
        {
            described.push(Described { name, kind, value: text });
        }
    }
    described
}
