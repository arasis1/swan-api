//! Evaluate item ID predicates on the registry snapshot shared by all server scripts.
use super::{Cursor, Error, arrays::Element, filter::IdPattern};

impl Cursor<'_> {
    pub(super) fn filtered_item_ids(&mut self, ids: Option<&[String]>) -> Result<Vec<String>, Error> {
        self.parts(&[".", "of", "("])?;
        self.skip()?;
        let pattern = if self.eat("new")? {
            self.parts(&["RegExp", "("])?;
            let body = self.string()?;
            self.expect(")")?;
            format!("/{body}/")
        } else { self.filter_regex()? };
        let pattern = IdPattern::parse(&pattern).map_err(|e| self.error(e))?;
        self.parts(&[")", ".", "itemIds", ".", "filter", "("])?;
        let id = self.callback_receiver()?;
        let exclude = self.eat("{")?;
        let terms = if exclude {
            self.excluded_names(&id)?
        } else if self.eat("Array")? {
            self.parts(&[".", "isArray", "("])?;
            let key = self.startup_key()?;
            self.parts(&[")", "&&"])?;
            if self.startup_key()? != key { return Err(self.error("mismatched array guard")); }
            self.parts(&[".", "some", "("])?;
            let term = self.callback_receiver()?;
            if term == id { return Err(self.error("shadowed item ID")); }
            self.parts(&[&id, ".", "includes", "(", &term, ")", ")"])?;
            match self.globals.get(&key) {
                Some(Element::Array(rows)) => self.item_terms(rows, false)?,
                _ => Vec::new(),
            }
        } else {
            if self.ident()? != id { return Err(self.error("mismatched item filter parameter")); }
            self.parts(&[".", "includes", "("])?;
            let term = self.string()?;
            self.expect(")")?;
            vec![term]
        };
        self.expect(")")?;
        let mut result = Vec::new();
        for key in ids.ok_or_else(|| self.error("missing registered item IDs for Ingredient.of"))? {
            if pattern.matches(key) && terms.iter().any(|term| key.contains(term)) != exclude {
                if result.len() >= 4096 { return Err(self.error("item selection limit exceeded")); }
                result.push(key.clone());
            }
        }
        Ok(result)
    }

    // The negative predicate tests a substring against the whole ID. A nested
    // row supplies its first element, not its optional tag or recipe metadata.
    fn excluded_names(&mut self, id: &str) -> Result<Vec<String>, Error> {
        self.parts(&["return", "!"])?;
        let list = self.ident()?;
        self.parts(&[".", "some", "("])?;
        let row = self.callback_receiver()?;
        self.parts(&["{", "const"])?;
        let term = self.local_name("", &Default::default())?;
        if [id, &row, &term, &list].into_iter().collect::<std::collections::HashSet<_>>().len() != 4 {
            return Err(self.error("shadowed filter binding"));
        }
        self.parts(&["=", "Array", ".", "isArray", "(", &row, ")", "?", &row, "[", "0", "]", ":", &row])?;
        self.statement_end()?;
        self.parts(&["return", id, ".", "includes", "(", &term, ")"])?;
        self.statement_end()?;
        self.parts(&["}", ")"])?;
        self.statement_end()?;
        self.expect("}")?;
        let Some(Element::Array(rows)) = self.binding.as_ref().and_then(|scope| scope.get(&list)) else {
            return Err(self.error(format!("expected bound item list {list}")));
        };
        self.item_terms(rows, true)
    }

    fn item_terms(&self, rows: &[Element], first: bool) -> Result<Vec<String>, Error> {
        rows.iter().map(|row| match row {
            Element::Text(s) => Ok(s.clone()),
            Element::Array(parts) if first => match parts.first() {
                Some(Element::Text(s)) => Ok(s.clone()),
                _ => Err(self.error("expected a string as first item name")),
            },
            _ => Err(self.error("expected string item name")),
        }).collect()
    }
}
