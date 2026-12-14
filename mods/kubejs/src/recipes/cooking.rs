//! Vanilla cooking schema and its single-input stonecutting counterpart.
use super::{Cursor, Error, arrays::Element};

impl Cursor<'_> {
    // Parse both arms, but never index a string or evaluate the unused Item.of.
    pub(super) fn stack_choice(&mut self) -> Result<Element, Error> {
        let name = self.ident()?;
        self.expect("===")?;
        if self.string()? != "string" { return Err(self.error("expected string type test")); }
        self.parts(&["?", "Item", ".", "of", "(", &name, ")", ":", "Item", ".", "of",
            "(", &name, "[", "0", "]", ",", &name, "[", "1", "]", "??"])?;
        let default = self.number()?.parse::<usize>().map_err(|_| self.error("expected stack count default"))?;
        self.expect(")")?;
        let stack = match self.binding.as_ref().and_then(|b| b.get(&name)) {
            Some(Element::Text(s)) => self.stack_json(s, None)?,
            Some(Element::Array(row)) => {
                let Some(Element::Text(s)) = row.first() else { return Err(self.error("expected stack id")); };
                let count = match row.get(1) {
                    None | Some(Element::Null) => default,
                    Some(Element::Integer(n)) if *n >= 0 => *n as usize,
                    _ => return Err(self.error("expected integer stack count")),
                };
                if !(1..=99).contains(&count) { return Err(self.error("invalid Item.of count")); }
                self.stack_json(s, Some(count))?
            }
            _ => return Err(self.error("expected string or counted stack")),
        };
        Ok(Element::ItemStack(stack))
    }

    // data/minecraft/kubejs/recipe_schema/cooking.json orders xp before time.
    fn cooking_value(&mut self, time: bool) -> Result<String, Error> {
        self.skip()?;
        let n = if self.remaining().starts_with(|c: char| c.is_ascii_digit()) {
            let start = self.pos;
            if let Ok(value) = self.number() {
                value.parse::<f64>().map_err(|_| self.error("expected cooking number"))?
            } else {
                self.pos = start;
                self.arithmetic(0, 0)?
            }
        } else {
            self.arithmetic(0, 0)?
        };
        if time {
            if n.fract() != 0.0 || !(0.0..=i32::MAX as f64).contains(&n) {
                return Err(self.error("expected nonnegative integer cooking ticks"));
            }
            Ok((n as i32).to_string())
        } else {
            let xp = n as f32;
            if xp < 0.0 || !xp.is_finite() { return Err(self.error("invalid cooking experience")); }
            Ok(xp.to_string())
        }
    }

    pub(super) fn cooking(&mut self, method: &str) -> Result<(String, String), Error> {
        let kind = if method == "campfireCooking" { "campfire_cooking" } else { method };
        let serializer = format!("minecraft:{kind}");
        let result = self.result_stack()?;
        self.expect(",")?;
        let (_, ingredient) = self.crafting_ingredient(false)?;
        let mut json = format!(r#"{{"type":"{serializer}","result":{result},"ingredient":{ingredient}"#);
        let mut xp = None;
        let mut ticks = None;
        if kind != "stonecutting" {
            for (slot, time) in [(&mut xp, false), (&mut ticks, true)] {
                if !self.eat(",")? { break; }
                self.skip()?;
                if self.remaining().starts_with(')') { break; }
                *slot = Some(self.cooking_value(time)?);
            }
        }
        self.eat(",")?;
        self.expect(")")?;
        if kind != "stonecutting" {
            loop {
                let start = self.pos;
                self.expect(".")?;
                let key = self.ident()?;
                let time = match key.as_str() {
                    "time" | "cookingTime" => true,
                    "xp" | "experience" => false,
                    "id" => { self.pos = start; break; }
                    _ => return Err(self.error(format!("unsupported cooking step {key}"))),
                };
                self.expect("(")?;
                let value = self.cooking_value(time)?;
                self.expect(")")?;
                if time { ticks = Some(value); } else { xp = Some(value); }
            }
            json.push_str(&format!(r#","experience":{},"cookingtime":{}"#,
                xp.as_deref().unwrap_or("0"), ticks.as_deref().unwrap_or("200")));
        }
        json.push('}');
        Ok((serializer, json))
    }
}
