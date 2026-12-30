use super::*;
use alloc::string::ToString;

impl Object {
    fn setting(&self, key: &str) -> Option<&'static str> {
        schema::setting_name(key, self.text(key)?)
    }

    // Match the live reader's names without dropping references to absent targets
    // when a partial folder is loaded.
    fn reference(&self, kind: &str, text: &str) -> String {
        if !dax_tmdl::is_reference(text) {
            return text.into();
        }
        let local = |name: &str| {
            self.find(kind, name)
                .map_or_else(|| name.to_string(), |o| o.name.clone())
        };
        match split_path(text).as_slice() {
            [name] => local(name),
            [table, member]
                if self.kind == "table" && table.to_lowercase() == self.name.to_lowercase() =>
            {
                local(member)
            }
            [table, member] => {
                let Some(t) = self.find("table", table) else {
                    return facts::path(&[table, member]);
                };
                let name = t.find(kind, member).map_or(member.as_ref(), |o| &o.name);
                facts::path(&[&t.name, name])
            }
            _ => text.into(),
        }
    }

    fn references(&self, root: &Object, p: &mut Preview, key: &str, fields: &[(&str, &str)]) {
        for &(field, kind) in fields {
            if let Some(value) = self.text(&field.to_ascii_lowercase()) {
                p.put(key, field, &root.reference(kind, value));
            }
        }
    }

    pub(super) fn preview(&self) -> Preview {
        let mut p = Preview::default();
        if let Some(value) = self.text("collation") {
            p.put("model", "collation", value);
        }
        for field in ["valueFilterBehavior", "selectionExpressionBehavior"] {
            if let Some(value) = self
                .setting(&field.to_ascii_lowercase())
                .filter(|v| *v != "automatic")
            {
                p.put("model", field, value);
            }
        }
        if let Some(n) = self.integer("disableautoexists").filter(|n| *n != -1) {
            p.put("model", "disableAutoExists", &n.to_string());
        }
        self.references(self, &mut p, "model", &[("defaultMeasure", "measure")]);
        for r in self
            .all("relationship")
            .filter(|r| r.flag("relyonreferentialintegrity"))
        {
            p.put(
                &facts::path(&["relationship", &r.name]),
                "relyOnReferentialIntegrity",
                "true",
            );
        }
        for t in self.all("table") {
            t.table_settings(self, &mut p);
        }
        p
    }

    fn table_settings(&self, root: &Object, p: &mut Preview) {
        let table = &self.name;
        if self.flag("showasvariationsonly") {
            p.put(
                &facts::path(&["table", table]),
                "showAsVariationsOnly",
                "true",
            );
        }
        for s in self.all("set") {
            p.calculated_set(
                table,
                &s.name,
                s.text("value").unwrap_or_default(),
                s.flag("isdynamic"),
            );
        }
        for c in self.all("column") {
            let key = facts::path(&["column", table, &c.name]);
            if let Some(context) = c.setting("expressioncontext").filter(|v| *v != "standard") {
                p.put(&key, "expressionContext", context);
            }
            for v in c.all("variation") {
                let key = facts::path(&["variation", table, &c.name, &v.name]);
                p.put(&key, "isDefault", &v.flag("isdefault").to_string());
                v.references(
                    root,
                    p,
                    &key,
                    &[
                        ("relationship", "relationship"),
                        ("defaultHierarchy", "hierarchy"),
                        ("defaultColumn", "column"),
                    ],
                );
            }
            if let Some(d) = c.child("relatedcolumndetails") {
                let mut names: Vec<_> = d
                    .all("groupbycolumn")
                    .map(|g| self.reference("column", g.text("value").unwrap_or_default()))
                    .collect();
                names.sort();
                p.put(&key, "groupByColumns", &format!("{names:?}"));
            }
            if let Some(a) = c.child("alternateof") {
                a.references(
                    root,
                    p,
                    &key,
                    &[("baseTable", "table"), ("baseColumn", "column")],
                );
                p.put(
                    &key,
                    "summarization",
                    a.setting("summarization").unwrap_or("groupby"),
                );
            }
        }
        for cal in self.all("calendar") {
            let key = facts::path(&["calendar", table, &cal.name]);
            for group in cal.all("calendarcolumngroup") {
                let unit = group
                    .text("timeunit")
                    .unwrap_or("unknown")
                    .to_ascii_lowercase();
                let primary =
                    self.reference("column", group.text("primarycolumn").unwrap_or_default());
                let others = group
                    .all("associatedcolumn")
                    .chain(group.all("column"))
                    .map(|c| {
                        self.reference(
                            "column",
                            c.text("value")
                                .or_else(|| c.text("expression"))
                                .unwrap_or(&c.name),
                        )
                    })
                    .collect();
                p.group(&key, &unit, &primary, others);
            }
        }
    }
}
