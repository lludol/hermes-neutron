//! The templates of Hermes for a new routine, which it calls blueprints. Hermes gives each one filled in with its
//! defaults, and says which questions it has, but not where their answers go in the instruction. So this finds the
//! defaults there, and leaves out a question whose place isn't sure. Its default can still be changed in the text.

use gpui::SharedString;
use serde_json::Value;

/// The questions that the form has fields of its own for: the time, the days, and where the results go.
const OWN: [&str; 5] = ["time", "day", "recurrence", "deliver", "schedule"];

/// What Hermes makes the fields of the time and the days into.
const DERIVED: [&str; 3] = ["minute", "hour", "dow"];

/// One question of a template.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    name: String,
    pub label: SharedString,
    pub help: SharedString,
    pub default: String,
    /// What can be chosen. If there is nothing, the user writes.
    pub options: Vec<String>,
    /// It says when the routine runs, and not what it does.
    pub is_schedule: bool,
}

/// A part of a text: as it is, or the answer to the question with this number.
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Text(String),
    Slot(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Template {
    pub key: SharedString,
    pub title: SharedString,
    pub about: SharedString,
    pub name: String,
    pub skills: Vec<String>,
    /// Where the results go, if the template says it.
    pub deliver: Option<String>,
    pub slots: Vec<Slot>,
    prompt: Vec<Piece>,
    schedule: Vec<Piece>,
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// The templates in the answer of Hermes. One that it couldn't fill in is left out, since nobody could know its
/// instruction, and so is each one of a Hermes that doesn't fill them in.
pub fn templates(answer: &Value) -> Option<Vec<Template>> {
    Some(answer["blueprints"].as_array()?.iter().filter_map(Template::parse).collect())
}

impl Template {
    fn parse(value: &Value) -> Option<Self> {
        let filled = &value["prefill"];
        let (prompt, schedule) = (text(&filled["prompt"]), text(&filled["schedule"]));
        let key = text(&value["key"]);
        if key.is_empty() || prompt.is_empty() || schedule.is_empty() {
            return None;
        }
        let title = [text(&value["title"]), key.clone()].into_iter().find(|it| !it.is_empty())?;
        let plan = text(&value["schedule"]);
        let slots = value["fields"].as_array().into_iter().flatten().filter_map(|it| slot(it, &plan));
        let mut slots: Vec<Slot> = slots.collect();
        let when = cut_schedule(&plan, &slots, &schedule);
        if when.is_none() {
            slots.retain(|slot| !slot.is_schedule);
        }
        let places = places(&prompt, &slots);
        let is_placed = |index: usize| slots[index].is_schedule || places.iter().any(|it| it.1 == index);
        let kept: Vec<usize> = (0..slots.len()).filter(|index| is_placed(*index)).collect();
        let renumber = |pieces: Vec<Piece>| {
            let new = |old: usize| kept.iter().position(|index| *index == old);
            let piece = |piece| match piece {
                Piece::Slot(old) => new(old).map(Piece::Slot),
                text => Some(text),
            };
            pieces.into_iter().filter_map(piece).collect::<Vec<_>>()
        };
        let skills = filled["skills"].as_array().into_iter().flatten().map(text);
        let name = text(&filled["name"]);
        Some(Self {
            key: key.into(),
            about: text(&value["description"]).into(),
            name: if name.is_empty() { title.clone() } else { name },
            title: title.into(),
            skills: skills.filter(|skill| !skill.is_empty()).collect(),
            // “origin” is the chat that it was made in, and there is none here.
            deliver: Some(text(&filled["deliver"])).filter(|it| !it.is_empty() && it != "origin"),
            prompt: renumber(cut(&prompt, &slots, &places)),
            schedule: when.map_or_else(|| vec![Piece::Text(schedule)], renumber),
            slots: kept.iter().map(|index| slots[*index].clone()).collect(),
        })
    }

    pub fn defaults(&self) -> Vec<String> {
        self.slots.iter().map(|slot| slot.default.clone()).collect()
    }

    pub fn prompt(&self, answers: &[String]) -> String {
        fill(&self.prompt, answers)
    }

    pub fn schedule(&self, answers: &[String]) -> String {
        tidy(&fill(&self.schedule, answers))
    }

    /// The question that has no answer yet.
    pub fn missing<'a>(&'a self, answers: &[String]) -> Option<&'a Slot> {
        self.slots.iter().zip(answers).find(|(_, answer)| answer.trim().is_empty()).map(|(slot, _)| slot)
    }
}

fn slot(value: &Value, plan: &str) -> Option<Slot> {
    let name = text(&value["name"]);
    let default = text(&value["default"]);
    let kind = value["type"].as_str()?;
    if !matches!(kind, "text" | "enum") || OWN.contains(&&*name) || name.is_empty() || default.is_empty() {
        return None;
    }
    // Other answers are fine too if they aren't strict.
    let is_closed = kind == "enum" && value["strict"] != false;
    let options = value["options"].as_array().filter(|_| is_closed).into_iter().flatten();
    let mut options: Vec<_> = options.map(text).filter(|option| !option.is_empty()).collect();
    if is_closed && !options.contains(&default) {
        options.insert(0, default.clone());
    }
    let label = Some(text(&value["label"])).filter(|label| !label.is_empty());
    Some(Slot {
        is_schedule: plan.contains(&format!("{{{name}}}")),
        label: label.unwrap_or_else(|| name.clone()).into(),
        help: text(&value["help"]).into(),
        name,
        default,
        options,
    })
}

/// Where the defaults are in the instruction, from its start: the place and the number of the question. What is there
/// more than once, or in another one, isn't sure.
fn places(prompt: &str, slots: &[Slot]) -> Vec<(usize, usize)> {
    let place = |(index, slot): (usize, &Slot)| {
        let start = prompt.find(&slot.default)?;
        let is_only = prompt.rfind(&slot.default) == Some(start);
        (is_only && !slot.is_schedule).then_some((start, index))
    };
    let mut places: Vec<_> = slots.iter().enumerate().filter_map(place).collect();
    places.sort_unstable();
    let mut end = 0;
    places.retain(|(start, index)| {
        let is_free = *start >= end;
        if is_free {
            end = start + slots[*index].default.len();
        }
        is_free
    });
    places
}

fn cut(prompt: &str, slots: &[Slot], places: &[(usize, usize)]) -> Vec<Piece> {
    let (mut pieces, mut rest) = (Vec::new(), 0);
    for (start, index) in places {
        pieces.push(Piece::Text(prompt[rest..*start].to_owned()));
        pieces.push(Piece::Slot(*index));
        rest = start + slots[*index].default.len();
    }
    pieces.push(Piece::Text(prompt[rest..].to_owned()));
    pieces
}

/// The schedule as Hermes filled it in, with the places of the questions about it from its `plan`. There is none if
/// that gives something else than what Hermes made.
fn cut_schedule(plan: &str, slots: &[Slot], filled: &str) -> Option<Vec<Piece>> {
    let parts: Vec<_> = plan.split_whitespace().collect();
    let done: Vec<_> = filled.split_whitespace().collect();
    if parts.len() != done.len() || !slots.iter().any(|slot| slot.is_schedule) {
        return None;
    }
    let mut pieces = Vec::new();
    for (index, (part, done)) in parts.iter().zip(done).enumerate() {
        if index > 0 {
            pieces.push(Piece::Text(" ".into()));
        }
        // What comes from the time and the days is taken as Hermes made it.
        if DERIVED.iter().any(|name| part.contains(&format!("{{{name}}}"))) {
            pieces.push(Piece::Text(done.to_owned()));
            continue;
        }
        let mut rest = *part;
        while let Some((before, (name, after))) =
            rest.split_once('{').and_then(|(before, it)| Some((before, it.split_once('}')?)))
        {
            pieces.push(Piece::Text(before.to_owned()));
            pieces.push(Piece::Slot(slots.iter().position(|slot| slot.name == name)?));
            rest = after;
        }
        pieces.push(Piece::Text(rest.to_owned()));
    }
    let defaults: Vec<_> = slots.iter().map(|slot| slot.default.clone()).collect();
    (fill(&pieces, &defaults) == done_text(filled)).then_some(pieces)
}

fn done_text(filled: &str) -> String {
    filled.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fill(pieces: &[Piece], answers: &[String]) -> String {
    let piece = |piece: &Piece| match piece {
        Piece::Text(text) => text.clone(),
        Piece::Slot(index) => answers.get(*index).cloned().unwrap_or_default(),
    };
    pieces.iter().map(piece).collect()
}

/// Templates offer steps as long as the whole field, such as “every 60 minutes” as `*/60`. That is the same as its
/// first value, which all can read.
fn tidy(schedule: &str) -> String {
    let fields = schedule.split_whitespace().enumerate().map(|(index, field)| {
        let whole = [60, 24].get(index);
        let step = field.strip_prefix("*/").and_then(|step| step.parse::<u32>().ok());
        if step.zip(whole).is_some_and(|(step, whole)| step >= *whole) { "0" } else { field }
    });
    fields.collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;
    use serde_json::json;

    fn field(name: &str, kind: &str, default: &str, options: &[&str]) -> Value {
        json!({"name": name, "type": kind, "label": format!("{name}?"), "default": default, "options": options,
            "optional": false, "strict": name != "deliver", "help": ""})
    }

    fn template(plan: &str, fields: Value, prompt: &str, schedule: &str) -> Value {
        json!({"key": "a", "title": "A", "description": "About", "fields": fields, "schedule": plan,
            "prefill": {"prompt": prompt, "schedule": schedule, "name": "A", "deliver": "origin"}})
    }

    fn answers(all: &[&str]) -> Vec<String> {
        all.iter().map(|it| (*it).to_owned()).collect()
    }

    #[test]
    fn puts_answers_where_the_defaults_were() {
        let fields = json!([
            field("topic", "text", "AI and technology", &[]),
            field("time", "time", "18:00", &[]),
            field("recurrence", "weekdays", "weekdays", &["everyday", "weekdays"]),
            field("count", "enum", "5", &["3", "5", "8"]),
            field("deliver", "enum", "origin", &["origin", "local"]),
        ]);
        let prompt = "Look for: AI and technology. At most 5 bullets.";
        let mut value = template("{minute} {hour} * * {dow}", fields, prompt, "0 18 * * 1-5");
        value["prefill"]["skills"] = json!(["web", ""]);
        let made = Template::parse(&value).unwrap();
        let labels: Vec<_> = made.slots.iter().map(|slot| &*slot.label).collect();
        assert_eq!(labels, ["topic?", "count?"]);
        assert_eq!((&made.skills, &made.deliver), (&answers(&["web"]), &None));
        assert_eq!(made.prompt(&made.defaults()), prompt);
        assert_eq!(made.schedule(&made.defaults()), "0 18 * * 1-5");
        assert_eq!(made.prompt(&answers(&["5 {count}", "8"])), "Look for: 5 {count}. At most 8 bullets.");
        assert_eq!(made.missing(&answers(&["x", "5"])), None);
        assert_eq!(made.missing(&answers(&[" ", "5"])).map(|slot| &*slot.label), Some("topic?"));
    }

    #[test]
    fn puts_answers_into_the_schedule() {
        let fields = json!([
            field("every", "enum", "1", &["1", "2"]),
            field("start", "enum", "9", &["7", "9"]),
            field("end", "enum", "17", &["17", "19"]),
        ]);
        let value = template("0 {start}-{end}/{every} * * 1-5", fields, "Drink 1 glass.", "0 9-17/1 * * 1-5");
        let made = Template::parse(&value).unwrap();
        assert!(made.slots.iter().all(|slot| slot.is_schedule));
        assert_eq!(made.schedule(&answers(&["2", "7", "19"])), "0 7-19/2 * * 1-5");
        assert_eq!(made.prompt(&answers(&["2", "7", "19"])), "Drink 1 glass.");

        let every = |plan: &str, step: &str, filled: &str| {
            let fields = json!([field("step", "enum", step, &["30", "60"])]);
            Template::parse(&template(plan, fields, "Look.", filled)).unwrap()
        };
        let made = every("*/{step} * * * *", "30", "*/30 * * * *");
        assert_eq!(made.schedule(&answers(&["60"])), "0 * * * *");
        assert_eq!(every("0 */{step} * * *", "6", "0 */6 * * *").schedule(&answers(&["24"])), "0 0 * * *");
        // Hermes made something else of it, so nothing is asked, and its schedule stays.
        let made = every("*/{step} * * * *", "30", "*/15 * * * *");
        assert_eq!((made.slots.len(), made.schedule(&[])), (0, "*/15 * * * *".into()));
    }

    #[test]
    fn asks_nothing_whose_place_is_not_sure() {
        let slots = |prompt: &str, all: &[&str]| {
            let fields: Vec<_> = all.iter().map(|it| field(it, "text", it, &[])).collect();
            let made = Template::parse(&template("0 9 * * *", json!(fields), prompt, "0 9 * * *")).unwrap();
            assert_eq!(made.prompt(&made.defaults()), prompt);
            made.slots.iter().map(|slot| slot.default.clone()).collect::<Vec<_>>()
        };
        assert_eq!(slots("tea or tea, and milk", &["tea", "milk"]), ["milk"]);
        assert_eq!(slots("green tea", &["tea", "green tea", "cake"]), ["green tea"]);
    }

    #[test]
    fn leaves_out_what_hermes_did_not_fill_in() {
        let mut value = template("0 9 * * *", json!([]), "Look.", "0 9 * * *");
        assert!(Template::parse(&value).is_some());
        value["prefill"] = Value::Null;
        assert_eq!(templates(&json!({"blueprints": [value, "odd"]})), Some(vec![]));
        assert_eq!(templates(&json!(null)), None);
    }

    proptest! {
        #[test]
        fn loses_nothing_of_an_instruction(
            prompt in random::text(&["{", "}", "a", "word", "é"]),
            defaults in proptest::collection::vec(random::text(&["a", "word"]), 0..5),
            plan in random::text(&["{", "}", "{s0}", "{s1}", "{hour}", "*/", " "]),
            schedule in random::text(&["*", " ", "0", "a", "*/60"]),
        ) {
            let fields = defaults.iter().enumerate().map(|(index, it)| field(&format!("s{index}"), "text", it, &[]));
            let fields: Vec<_> = fields.collect();
            if let Some(made) = Template::parse(&template(&plan, json!(fields), &prompt, &schedule)) {
                prop_assert_eq!(made.prompt(&made.defaults()), prompt.trim());
                prop_assert_eq!(made.schedule(&made.defaults()), tidy(&schedule));
                made.prompt(&[]);
            }
        }
    }
}
