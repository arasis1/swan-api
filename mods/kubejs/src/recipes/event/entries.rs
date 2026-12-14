use super::{Arrays, Cursor, Error, HashSet, Output, Parameters, arrays::Element, function_decls};

impl Cursor<'_> {
    pub(super) fn entries_loop(&mut self, event: &str, arrays: &Arrays, out: &mut Output,
        mut visit: impl FnMut(&mut Self, &mut Output) -> Result<(), Error>) -> Result<(), Error>
    {
        self.parts(&[".", "entries", "("])?;
        if self.ident()? != "global" {
            return Err(self.error("expected global object in Object.entries"));
        }
        let Element::Object(mut rows) = self.copy_member("global", 0)? else {
            return Err(self.error("expected fixed object in Object.entries"));
        };
        self.parts(&[")", ".", "forEach", "("])?;
        let Parameters::Tuple(names) = self.array_parameters(event, arrays)? else {
            return Err(self.error("expected destructured Object.entries pair"));
        };
        let [key, value] = names.as_slice() else {
            return Err(self.error("expected two Object.entries bindings"));
        };
        if names.iter().any(|n| self.binding.as_ref().is_some_and(|b| b.contains_key(n))
            || out.captures.helpers.contains_key(n) || matches!(n.as_str(), "global" | "Object"))
        {
            return Err(self.error("conflicting Object.entries binding"));
        }
        self.expect("{")?;
        if out.member_depth >= 4 || rows.len() > 256 {
            return Err(self.error("Object.entries expansion limit exceeded"));
        }
        out.reserve_rows(self, rows.len())?;
        // Match shared/expr.rs own_keys. A stable sort retains insertion order
        // for non-index names, including fields overwritten by Object.assign.
        rows.sort_by_key(|(k, _)| {
            if k.len() > 1 && k.starts_with('0') || k.starts_with('+') { return u32::MAX; }
            k.parse::<u32>().unwrap_or(u32::MAX)
        });
        if rows.is_empty() {
            function_decls::scan(self, Some('}'))?;
        } else {
            let start = self.pos;
            let outer = self.binding.is_some();
            let keep: HashSet<_> = self.binding.get_or_insert_default().keys().cloned().collect();
            out.member_depth += 1;
            let result = rows.into_iter().enumerate().try_for_each(|(index, (k, v))| {
                self.pos = start;
                let scope = self.binding.as_mut().unwrap();
                scope.insert(key.clone(), Element::Text(k));
                scope.insert(value.clone(), v);
                let result = visit(self, out);
                self.binding.as_mut().unwrap().retain(|name, _| keep.contains(name));
                result.map_err(|mut err| {
                    err.message = format!("Object.entries[{index}]: {}", err.message);
                    err
                })
            });
            out.member_depth -= 1;
            if !outer { self.binding = None; }
            result?;
        }
        self.expect(")")?;
        self.statement_end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::Globals;

    const LOOP: &str = ".entries(global.data).forEach(([key, value]) => { check() }); next";

    fn cursor(source: &str) -> Cursor<'_> {
        let mut globals = Globals::default();
        globals.load_lists("global.data = {z:0, '09':1, '9':2, '2':3};
            Object.assign(global.data, {z:4, a:5});", &HashSet::new()).unwrap();
        let mut c = Cursor::new(source);
        c.globals = globals.0;
        c
    }

    #[test]
    fn ordered_pairs_keep_outer_scope_and_resume_after_callback() {
        let mut c = cursor(LOOP);
        c.binding = Some([("outside".into(), Element::Bool(true))].into());
        let mut out = Output { nested_rows: 4091, ..Output::default() };
        let mut rows = Vec::new();
        c.entries_loop("event", &Arrays::new(), &mut out, |c, out| {
            assert_eq!(out.member_depth, 1);
            let scope = c.binding.as_mut().unwrap();
            assert!(matches!(scope["outside"], Element::Bool(true)));
            let Element::Text(k) = &scope["key"] else { panic!() };
            let Element::Integer(v) = scope["value"] else { panic!() };
            rows.push((k.clone(), v));
            assert!(scope.insert("temp".into(), Element::Null).is_none());
            c.parts(&["check", "(", ")", "}"])
        }).unwrap();
        assert_eq!(rows, [("2", 3), ("9", 2), ("z", 4), ("09", 1), ("a", 5)]
            .map(|(k, v)| (k.to_owned(), v)));
        assert_eq!(c.binding.as_ref().unwrap().len(), 1);
        assert_eq!((out.nested_rows, out.member_depth), (4096, 0));
        assert_eq!(c.ident().unwrap(), "next");
    }

    #[test]
    fn rejects_conflicts_invalid_pairs_and_excess_work_before_body() {
        for (from, to) in [
            ("global", "other"), ("data", "missing"), ("key, value", "key"),
            ("value", "key"), ("key", "event"), ("key", "outside"),
            ("[key, value]", "pair"), (") =>", ")\n=>"), ("forEach", "map"),
        ] {
            let source = LOOP.replace(from, to);
            let mut c = cursor(&source);
            c.binding = Some([("outside".into(), Element::Null)].into());
            assert!(c.entries_loop("event", &Arrays::new(), &mut Output::default(),
                |_, _| panic!("{source}")).is_err(), "{source}");
        }
        for (nested_rows, member_depth, bytes) in [(4092, 0, 0), (0, 4, 0), (0, 0, 16 * 1024 * 1024)] {
            let mut c = cursor(LOOP);
            c.copied_bytes = bytes;
            let mut out = Output { nested_rows, member_depth, ..Output::default() };
            assert!(c.entries_loop("e", &Arrays::new(), &mut out, |_, _| panic!()).is_err());
        }
    }

    #[test]
    fn restores_after_body_error_and_skips_empty_objects() {
        let mut c = cursor(LOOP);
        let mut out = Output::default();
        let err = c.entries_loop("e", &Arrays::new(), &mut out, |c, _| Err(c.error("body"))).unwrap_err();
        assert_eq!(err.message, "Object.entries[0]: body");
        assert!(c.binding.is_none());
        assert_eq!(out.member_depth, 0);

        let mut c = Cursor::new("ServerEvents.recipes(e=>{
            Object.entries(global.data).forEach(([k,v])=>{ignored({})})
            e.remove({id:'x:y'})
        })");
        let mut globals = Globals::default();
        globals.load_startup("global.data = {};").unwrap();
        c.globals = globals.0;
        assert!(matches!(c.calls(true).unwrap().as_slice(), [super::super::Call::Remove { line: 3, .. }]));
    }
}
