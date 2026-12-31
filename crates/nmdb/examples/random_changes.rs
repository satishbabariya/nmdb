//! Makes a database with random changes, which are always the same ones for a seed: `random_changes <file> <seed> <transactions>`.
//!
//! `make wasm-check` in realm-rust runs it on the computer and as WebAssembly, and compares the files.

use nmdb::dynamic::{Class, Property, Type, Value};
use nmdb::{Config, Error};

struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        // SplitMix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % end
    }

    /// Numbers of all sizes, because each size has another form in the file.
    fn int(&mut self) -> i64 {
        let bits = self.below(64);
        let value = (self.below(1 << bits) as i64).wrapping_add(self.below(3) as i64);
        if self.below(2) == 0 { value } else { value.wrapping_neg() }
    }

    fn text(&mut self) -> String {
        let longest = [4, 16, 70, 300, 5000][self.below(5) as usize];
        let words = ["ada ", "größe ", "x", "Milk", "東京", " "];
        let mut text = String::new();
        for _ in 0..self.below(longest) / 3 {
            text.push_str(words[self.below(6) as usize]);
        }
        text
    }
}

fn main() -> Result<(), Error> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [path, seed, transactions] = &arguments[..] else { panic!("it needs a file, a seed and a number of transactions") };
    let mut random = Random(seed.parse().expect("the seed is a number"));
    let part = Class::new("Part").embedded().property(Property::new("x", Type::Double)).property(Property::new("note", Type::String));
    let thing = Class::new("Thing")
        .primary_key("id", Type::Int)
        .property(Property::new("name", Type::String).indexed())
        .property(Property::new("words", Type::String).full_text())
        .property(Property::new("number", Type::Int).optional().indexed())
        .property(Property::new("float", Type::Float))
        .property(Property::new("flag", Type::Bool).indexed())
        .property(Property::new("bytes", Type::Binary).optional())
        .property(Property::new("time", Type::Timestamp).indexed())
        .property(Property::new("uuid", Type::Uuid).optional().indexed())
        .property(Property::new("decimal", Type::Decimal))
        .property(Property::new("link", Type::Link("Thing".into())))
        .property(Property::new("links", Type::Link("Thing".into())).list())
        .property(Property::new("numbers", Type::Int).list())
        .property(Property::new("tags", Type::String).set())
        .property(Property::new("map", Type::String).dictionary())
        .property(Property::new("part", Type::Link("Part".into())));
    let named = Class::new("Named").primary_key("name", Type::String).property(Property::new("number", Type::Int));
    let config = Config::new(path).class(part).class(thing).class(named);
    let mut database = config.open()?;
    for transaction in 0..transactions.parse::<u64>().expect("the number is a number") {
        if transaction % 40 == 39 {
            drop(database);
            database = config.open()?;
        }
        database.write(|tx| {
            for _ in 0..1 + random.below(60) {
                let (id, other) = (random.below(3000) as i64, random.below(3000) as i64);
                if random.below(8) == 0 {
                    if let Some(key) = tx.dynamic().find("Thing", id)?.map(|object| object.key()) {
                        tx.dynamic_mut().delete(key)?;
                    }
                    continue;
                }
                if random.below(4) == 0 {
                    let (name, number) = (random.text(), random.int());
                    tx.dynamic_mut().find_or_create("Named", &*name)?.0.set("number", number)?;
                    continue;
                }
                let other = tx.dynamic().find("Thing", other)?.map(|object| object.key());
                let (mut object, _) = tx.dynamic_mut().find_or_create("Thing", id)?;
                for _ in 0..random.below(8) {
                    let text = random.text();
                    let number = random.int();
                    match random.below(17) {
                        0 | 1 => drop(object.set("name", &*text)?),
                        2 => drop(object.set("words", &*text)?),
                        3 => drop(object.set("number", (number % 3 != 0).then_some(number))?),
                        4 => drop(object.set("float", number as f32)?),
                        5 => drop(object.set("flag", number % 2 == 0)?),
                        6 => drop(object.set("bytes", Value::Binary(text.as_bytes()))?),
                        7 => drop(object.set("time", Value::Timestamp(number / 1000, (number % 1000) as i32))?),
                        8 => drop(object.set("uuid", Value::Uuid(core::array::from_fn(|_| random.below(256) as u8)))?),
                        9 => drop(object.set("decimal", Value::Decimal(number.to_string().parse().expect("it is a number")))?),
                        10 => drop(object.set("link", other.map_or(Value::Null, Value::Link))?),
                        11 => {
                            if let Some(other) = other {
                                object.list("links")?.push(other)?;
                            }
                        }
                        12 | 13 => {
                            let mut numbers = object.list("numbers")?;
                            let most = 1 + random.below(300);
                            for _ in 0..random.below(most) {
                                let len = numbers.view().len()? as u64;
                                numbers.insert(random.below(len + 1) as usize, random.int())?;
                            }
                        }
                        14 => drop(object.set_of("tags")?.insert(&*text)?),
                        15 => {
                            let mut map = object.dictionary("map")?;
                            map.insert(&format!("key{}", random.below(40)), &*text)?;
                            map.remove(&format!("key{}", random.below(40)))?;
                        }
                        _ => drop(object.create_embedded("part")?.set("x", number as f64)?.set("note", &*text)?),
                    }
                }
            }
            Ok::<_, Error>(())
        })?;
    }
    Ok(())
}
