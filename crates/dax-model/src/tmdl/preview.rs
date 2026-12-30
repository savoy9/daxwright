use super::*;
use alloc::string::ToString;

fn reference(text: &str) -> String {
    let parts = split_path(text);
    match parts.as_slice() {
        [table, member] => facts::path(&[table, member]),
        _ => parts.join("|"),
    }
}

impl Object {
    fn references(&self, p: &mut Preview, key: &str, fields: &[&str]) {
        for field in fields {
            if let Some(value) = self.text(&field.to_ascii_lowercase()) {
                p.put(key, field, &reference(value));
            }
        }
    }

    pub(super) fn preview(&self) -> Preview {
        let mut p = Preview::default();
        if let Some(value) = self.text("collation") {
            p.put("model", "collation", value);
        }
        for field in ["valueFilterBehavior", "selectionExpressionBehavior"] {
            let value = self
                .text(&field.to_ascii_lowercase())
                .unwrap_or("automatic");
            if !value.eq_ignore_ascii_case("automatic") {
                p.put("model", field, &value.to_ascii_lowercase());
            }
        }
        if let Some(n) = self.integer("disableautoexists").filter(|n| *n != -1) {
            p.put("model", "disableAutoExists", &n.to_string());
        }
        self.references(&mut p, "model", &["defaultMeasure"]);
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
            t.table_settings(&mut p);
        }
        p
    }

    fn table_settings(&self, p: &mut Preview) {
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
            if let Some(context) = c
                .text("expressioncontext")
                .filter(|v| !v.eq_ignore_ascii_case("standard"))
            {
                p.put(&key, "expressionContext", &context.to_ascii_lowercase());
            }
            for v in c.all("variation") {
                let key = facts::path(&["variation", table, &c.name, &v.name]);
                p.put(&key, "isDefault", &v.flag("isdefault").to_string());
                v.references(
                    p,
                    &key,
                    &["relationship", "defaultHierarchy", "defaultColumn"],
                );
            }
            if let Some(d) = c.child("relatedcolumndetails") {
                let mut names: Vec<_> = d
                    .all("groupbycolumn")
                    .map(|g| reference(g.text("value").unwrap_or_default()))
                    .collect();
                names.sort();
                p.put(&key, "groupByColumns", &format!("{names:?}"));
            }
            if let Some(a) = c.child("alternateof") {
                a.references(p, &key, &["baseTable", "baseColumn"]);
                p.put(
                    &key,
                    "summarization",
                    &a.text("summarization")
                        .unwrap_or("groupBy")
                        .to_ascii_lowercase(),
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
                let primary = reference(group.text("primarycolumn").unwrap_or_default());
                let others = group
                    .all("associatedcolumn")
                    .chain(group.all("column"))
                    .map(|c| {
                        reference(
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
