//! What a program asks for. See [`wire`](crate::wire).

use nmdb::dynamic::{name_in_queries, Results, Value};
use nmdb::{Changes, ErrorKind, View, Watch};

use crate::data::send_object;
use crate::schema::{Classes, Declared};
use crate::wire::{invalid, request, Message, Reader};
use crate::{Error, Result};

/// How many parts can be inside each other for a watch to see a change of the innermost. It is in the `DeepChangeChecker` of the engine.
const WATCHED_DEPTH: usize = 3;

pub(crate) struct Query<'a> {
    class: u16,
    text: &'a str,
    arguments: Vec<Value<'a>>,
    skip: usize,
    limit: usize,
}

impl<'a> Query<'a> {
    pub fn parse(reader: &mut Reader<'a>) -> Result<Self> {
        let (class, text) = (reader.u16()?, reader.text()?);
        let arguments = (0..reader.u16()?).map(|_| reader.value()).collect::<Result<_>>()?;
        let (skip, limit) = (reader.u32()? as usize, reader.u32()? as usize);
        reader.end()?;
        Ok(Query { class, text, arguments, skip, limit })
    }

    pub fn declared<'c>(&self, classes: &'c Classes) -> Result<&'c Declared> {
        classes.get(self.class)
    }

    /// The text for the engine, and the arguments.
    pub fn for_engine(&self) -> Result<(String, &[Value<'a>])> {
        Ok((with_names(self.text)?, &self.arguments))
    }

    fn run<'v>(&self, view: &'v View, classes: &Classes) -> Result<Results<'v>> {
        let class = &self.declared(classes)?.name;
        if self.text.is_empty() {
            return Ok(view.dynamic().all(class)?);
        }
        let (text, arguments) = self.for_engine()?;
        Ok(view.dynamic().query(class, &text, arguments)?)
    }
}

/// Puts what the language of queries calls a property in the place of each name between backticks.
fn with_names(text: &str) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut quote = None;
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        match quote {
            None if c == '`' => {
                let (name, after) = rest.as_str().split_once('`').ok_or_else(|| invalid("A name in a query has no end"))?;
                out.push_str(&name_in_queries(name));
                rest = after.chars();
                continue;
            }
            None if c == '"' || c == '\'' => quote = Some(c),
            Some(_) if c == '\\' => {
                out.push(c);
                out.extend(rest.next());
                continue;
            }
            Some(end) if c == end => quote = None,
            _ => {}
        }
        out.push(c);
    }
    Ok(out)
}

/// Answers a request. It is an error if the answer has more objects than fit in the size for it.
pub(crate) fn read(view: &View, classes: &Classes, message: &[u8]) -> Result<Vec<u8>> {
    let mut reader = Reader::new(message);
    let mut answer = Message::default();
    match reader.u8()? {
        request::ROWS => {
            let query = Query::parse(&mut reader)?;
            let found = query.run(view, classes)?;
            let count = found.len()?.saturating_sub(query.skip).min(query.limit);
            answer.len(count)?;
            for index in query.skip..query.skip + count {
                send_object(&mut answer, view, classes, query.class.into(), &found.get(index)?)?;
                if answer.0.len() > classes.max_answer {
                    return Err(Error::new(ErrorKind::TooLarge, "The result is too large. A query can have a limit"));
                }
            }
        }
        request::COUNT => {
            let query = Query::parse(&mut reader)?;
            let count = query.run(view, classes)?.len()?.saturating_sub(query.skip).min(query.limit);
            answer.u64(count as u64);
        }
        request::FIND => {
            let (class, key) = parse_find(&mut reader)?;
            let found = view.dynamic().find(&classes.get(class)?.name, key)?;
            answer.len(found.iter().len())?;
            if let Some(object) = found {
                send_object(&mut answer, view, classes, class.into(), &object)?;
            }
        }
        what @ request::MIN..=request::AVERAGE => {
            let property = reader.text()?;
            let query = Query::parse(&mut reader)?;
            if query.skip != 0 || query.limit != u32::MAX as usize {
                return Err(invalid("A sum and its like cannot have a limit"));
            }
            let found = query.run(view, classes)?;
            let value = match what {
                request::MIN => found.min(property)?,
                request::MAX => found.max(property)?,
                request::SUM => Some(found.sum(property)?),
                _ => found.average(property)?,
            };
            answer.value(value.unwrap_or(Value::Null))?;
        }
        other => return Err(invalid(format!("There is no request with the number {other}"))),
    }
    Ok(answer.0)
}

fn parse_find<'a>(reader: &mut Reader<'a>) -> Result<(u16, Value<'a>)> {
    let find = (reader.u16()?, reader.value()?);
    reader.end()?;
    Ok(find)
}

/// Finds when the answer to a request can be another one. True if it can also be another one without a change in the watch.
pub(crate) fn watch(view: &View, classes: &Classes, message: &[u8]) -> Result<(Watch<Changes>, bool)> {
    let mut reader = Reader::new(message);
    let (index, found) = match reader.u8()? {
        request::FIND => {
            let (index, key) = parse_find(&mut reader)?;
            let class = classes.get(index)?;
            (index, view.dynamic().query(&class.name, &format!("{} == $0", name_in_queries(&class.key()?.name)), &[key])?)
        }
        what => {
            if !matches!(what, request::ROWS | request::COUNT) {
                reader.text()?;
            }
            let query = Query::parse(&mut reader)?;
            (query.class, query.run(view, classes)?)
        }
    };
    Ok((found.watch()?, classes.has_parts_below(index.into(), WATCHED_DEPTH)))
}

#[cfg(test)]
mod tests {
    use super::with_names;

    #[test]
    fn names_are_translated_outside_of_texts() {
        assert_eq!(with_names("`title` == \"`a`\" AND `any`.`x` > $0").unwrap(), "title == \"`a`\" AND nmdb_name_616e79.x > $0");
        assert_eq!(with_names(r#"`a` == "\"`b`""#).unwrap(), r#"a == "\"`b`""#);
        assert!(with_names("`a").is_err());
    }
}
