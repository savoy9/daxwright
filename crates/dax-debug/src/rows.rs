//! One bounded, typed packet per core cell. Only the serializer has a row limit.
use super::*;
use dax_contract::{Column, ProbeChildren, ProbeRows, ResultSet, Value};
use dax_model::DataType;
use std::ops::Range;
use support::Capture;

mod proof;
mod shape;
pub(super) use proof::Proof;

pub(super) fn proof_size(packet: &str) -> u32 {
    // Each parent and leaf record ends in exactly one '!' (never a value tag).
    u32::try_from(packet.matches('!').count()).unwrap_or(u32::MAX)
}

// Escape only the current layer. Grandchildren already contain ^ and ;
// and must survive unpacking the enclosing records unchanged.
fn separators(depth: usize) -> (char, char) {
    if depth == 1 { ('^', ';') } else { ('~', '#') }
}

fn pack(value: &str, depth: usize) -> String {
    let (field, row) = separators(depth);
    format!(r#"SUBSTITUTE(SUBSTITUTE(({value}),"|","{field}"),UNICHAR(10),"{row}")"#)
}

fn unpack(value: &str, depth: usize) -> String {
    let (field, row) = separators(depth);
    value.replace(field, "|").replace(row, "\n")
}

pub(super) struct Source {
    table: String,
    filter: Option<String>,
    keys: Vec<Key>,
    iteration: Option<Iteration>,
    unique: bool,
    pub extended: bool,
}

#[derive(Clone)]
struct Key {
    label: String,
    reference: String,
    kind: Option<DataType>,
    origin: Target,
}

impl Key {
    fn new(table: &str, column: &dax_model::Column) -> Option<Self> {
        let kind = column.data_type?;
        if matches!(kind, DataType::Binary | DataType::Variant) {
            return None;
        }
        Some(Self {
            label: format!("{table}[{}]", column.name),
            reference: format!(
                "{}{}",
                dax_core::quote_table_name(table),
                dax_core::quote_bracketed_name(&column.name)
            ),
            kind: Some(kind),
            origin: Target::Column {
                table: table.into(),
                name: column.name.clone(),
            },
        })
    }
}

fn matches_type(value: &Value, kind: DataType) -> bool {
    matches!(
        (value, kind),
        (Value::Blank, _)
            | (Value::Integer(_), DataType::Int64)
            | (Value::Currency(_), DataType::Decimal)
            | (Value::Double(_), DataType::Double)
            | (Value::Boolean(_), DataType::Boolean)
            | (Value::DateTime(_), DataType::DateTime)
            | (Value::String(_), DataType::String)
    )
}

struct Iteration {
    kind: Capture,
    original: String,
    body: String,
    body_start: usize,
    range: Range<usize>,
}

impl Source {
    pub fn table(model: &Model, b: &Body<'_>, id: Id) -> Option<Self> {
        let (keys, extended) = shape::keys(model, b, id, 0)?;
        // None of these wrappers can duplicate an input tuple. TOPN can
        // return more rows than requested on ties, so retain the full table.
        let mut domain = id;
        let unique = loop {
            let args = b.args(domain);
            match (b.call(domain), args.as_slice()) {
                ("FILTER" | "CALCULATETABLE", [input, ..]) | ("TOPN", [_, input, ..]) => {
                    domain = *input;
                }
                // shape::keys has already excluded extensions and duplicate
                // labels. ALL(table) and VALUES(table) can repeat rows.
                ("SUMMARIZE", _) => break true,
                ("VALUES" | "DISTINCT" | "ALL", cols) => {
                    break cols
                        .iter()
                        .all(|&c| matches!(b.target(c), Some(Target::Column { .. })));
                }
                _ => break false,
            }
        };
        Some(Self {
            table: b.raw(id).into(),
            filter: None,
            keys,
            iteration: None,
            unique,
            extended,
        })
    }

    // A Boolean calculation filter iterates the distinct combinations of
    // its row reads, not the visible rows or columns consumed by aggregations.
    pub fn predicate(model: &Model, b: &Body<'_>, id: Id) -> Option<Self> {
        use dax_semantics::Kind;
        let mut pending = vec![id];
        let mut keys = vec![];
        let mut base = None;
        let mut seen = HashSet::new();
        while let Some(n) = pending.pop() {
            match b.kind(n) {
                N::BinaryExpression
                | N::ParenthesizedExpression
                | N::PrefixUnaryExpression
                | N::MembershipExpression => pending.extend(b.children(n).rev()),
                N::LiteralExpression => (),
                N::TableConstructorExpression
                    if b.bindings
                        .syntax
                        .elements(n)
                        .all(|e| b.kind(e) == N::LiteralExpression) => {}
                N::CallExpression => {
                    let f = lookup(b.call(n))?;
                    if !support::unchanged_scalar(f) {
                        return None;
                    }
                    let args = b.args(n);
                    for (i, &arg) in args.iter().enumerate().rev() {
                        match f.argument(i, args.len())?.kind {
                            Kind::Scalar => pending.push(arg),
                            Kind::Column | Kind::Keyword => (),
                            _ => return None,
                        }
                    }
                }
                _ => match b.target(n)? {
                    Target::Variable(_) => (),
                    Target::Column { table, name } => {
                        if base.replace(table).is_some_and(|t| t != table) {
                            return None;
                        }
                        if seen.insert(name) {
                            let t = model.tables.iter().find(|t| &t.name == table)?;
                            let c = t.columns.iter().find(|c| &c.name == name)?;
                            keys.push(Key::new(table, c)?);
                        }
                    }
                    _ => return None,
                },
            }
        }
        if !(1..=16).contains(&keys.len()) {
            return None;
        }
        let columns = keys
            .iter()
            .map(|k| k.reference.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let table = format!("ALL({columns})");
        let body = b.raw(id);
        Some(Self {
            filter: None,
            iteration: Some(Iteration {
                kind: Capture::Filter,
                original: format!("FILTER({table},{body})"),
                body: body.into(),
                body_start: b.range(id).start,
                range: b.range(id),
            }),
            table,
            keys,
            unique: false,
            extended: false,
        })
    }

    pub fn filter_input(model: &Model, b: &Body<'_>, id: Id) -> Option<Self> {
        if context::scalar(model, b, id, true, 0) {
            Self::predicate(model, b, id)
        } else {
            Self::table(model, b, id)
        }
    }

    // The argument's rows are evaluated outside the transition. Observe
    // visible tuples *inside* it instead, keeping every sibling in its slot.
    pub fn applied(&self, filters: &[&str], keep: bool) -> Option<Self> {
        let domain = self.visible()?;
        let input = self.iteration.as_ref().map_or(&self.table, |i| &i.original);
        Some(Self {
            table: format!("CALCULATETABLE({domain},{})", filters.join(",")),
            filter: Some(if keep {
                format!("KEEPFILTERS({input})")
            } else {
                input.clone()
            }),
            keys: self.keys.clone(),
            iteration: None,
            unique: true,
            extended: true,
        })
    }

    fn visible(&self) -> Option<String> {
        let Target::Column { table, .. } = &self.keys.first()?.origin else {
            return None;
        };
        if !self
            .keys
            .iter()
            .all(|k| matches!(&k.origin, Target::Column { table: t, .. } if t == table))
        {
            return None;
        }
        let keys = self
            .keys
            .iter()
            .map(|k| k.reference.as_str())
            .collect::<Vec<_>>()
            .join(",");
        Some(if self.keys.len() == 1 {
            format!("VALUES({keys})")
        } else {
            format!(
                "SUMMARIZE(VALUES({}),{keys})",
                dax_core::quote_table_name(table)
            )
        })
    }

    pub fn applied_filter(&self) -> bool {
        self.filter.is_some()
    }

    pub fn iterator(model: &Model, b: &Body<'_>, id: Id, kind: Capture) -> Option<Self> {
        let [table, body] = b.args(id)[..] else {
            return None;
        };
        let mut source = Self::table(model, b, table)?;
        source.iteration = Some(Iteration {
            kind,
            original: b.raw(id).into(),
            body: b.raw(body).into(),
            body_start: b.range(body).start,
            range: b.range(id),
        });
        Some(source)
    }

    pub fn count(&self) -> String {
        format!("COALESCE(COUNTROWS({}),0)", self.table)
    }

    pub fn size(&self, child: Option<&str>) -> String {
        match child {
            Some(child) => format!("COALESCE(SUMX({},1+({child})),0)", self.table),
            None => self.count(),
        }
    }

    pub fn selection(&self, expr: &str) -> String {
        // Only propose a candidate. Each reached row must verify it again.
        format!("MAXX({},{expr})", self.table)
    }

    pub fn parent(&self) -> bool {
        self.unique && self.nestable()
    }

    pub fn split_parent(&self, grouping: &visual::Grouping) -> bool {
        self.unique && grouping.split(self.keys.iter().map(|k| &k.label))
    }

    pub fn independent_of(&self, parent: &Self) -> bool {
        self.unique
            && self.keys.iter().all(|k| {
                parent.keys.iter().all(|p| {
                    matches!((&k.origin, &p.origin),
                        (Target::Column { table: t, name: a }, Target::Column { table: u, name: b })
                        if t == u && a != b)
                })
            })
    }

    pub fn preserves_pair(&self, pair: &[Target; 2]) -> bool {
        // A transition on just the grouped member can reach another
        // member of the tuple. Aliases and expanded foreign tables are
        // not evidence of a disjoint transition.
        let contains = |column: &Target| self.keys.iter().any(|k| &k.origin == column);
        contains(&pair[0]) == contains(&pair[1])
            && self.keys.iter().all(|k| {
                matches!((&k.origin, &pair[0]),
                    (Target::Column { table: t, .. }, Target::Column { table: u, .. }) if t == u)
            })
    }

    pub fn nestable(&self) -> bool {
        // The implicit FILTER spans just the Boolean predicate; unlike
        // an explicit FILTER, it has a distinct same-table key domain.
        self.iteration
            .as_ref()
            .is_none_or(|i| i.kind != Capture::Filter || i.range.start == i.body_start)
    }

    pub fn scalar(&self) -> bool {
        self.iteration.is_some()
    }

    pub fn rebuild(
        &self,
        p: &str,
        start: usize,
        occurrence: Range<usize>,
        child: &str,
        reference: Option<String>,
    ) -> Result<(Range<usize>, String)> {
        let table = &self.table;
        if let Some(filter) = &self.filter {
            // Never feed the observed tuples back as a new filter: doing so
            // would lose lineage and apply sibling filters a second time.
            return Ok((occurrence, filter.clone()));
        }
        let Some(i) = &self.iteration else {
            return Ok((
                occurrence,
                format!("(VAR {p}table = {table} RETURN {p}table)"),
            ));
        };
        // Capture at the start of the body, not outside the iterator. Calls
        // into another measure have already been rebuilt in that measure.
        let offset = i.body_start - start;
        if occurrence.start < offset || occurrence.end > offset + i.body.len() {
            return Err(error(
                "probe-path",
                "Child occurrence outside its iterator body.",
            ));
        }
        let mut body = i.body.clone();
        let range = occurrence.start - offset..occurrence.end - offset;
        if let Some(reference) = reference {
            body.replace_range(range, &reference);
        } else {
            body.replace_range(range, &format!("{p}captured"));
            body = format!("VAR {p}captured = ({child})\nRETURN {body}");
        }
        let expr = match i.kind {
            Capture::Filter => format!("FILTER({table},{body})"),
            Capture::Aggregate(name) => {
                format!(r#"{name}(ADDCOLUMNS({table},"{p}full",{body}),[{p}full])"#)
            }
        };
        Ok((i.range.start - start..i.range.end - start, expr))
    }

    pub fn packet(
        &self,
        p: &str,
        value: &str,
        reached: &str,
        limit: u32,
        fits: Option<&str>,
        depth: usize,
    ) -> String {
        let mut fields = String::new();
        for (n, key) in self.keys.iter().enumerate() {
            let field = encode(p, &key.reference, key.kind);
            fields.push_str(&format!(r#", "{p}k{n}", {field}"#));
        }
        let mut check = format!("COALESCE(COUNTROWS({p}rows),0) == {}", self.count());
        // Reject the domain before ADDCOLUMNS can build nested packets.
        let table = match fits {
            Some(fits) => format!("FILTER({},{fits})", self.table),
            None => self.table.clone(),
        };
        let input = if let Some(i) = &self.iteration {
            let child = if depth > 0 {
                // The tagged alphabet contains neither separator. Keep the
                // entire child packet in the record that produced it.
                let body = encode(p, &format!("[{p}full]"), None);
                fields.push_str(&format!(r#", "{p}body", {body}"#));
                pack(value, depth)
            } else {
                encode(p, value, None)
            };
            fields.push_str(&format!(r#", "{p}child", [{p}v]"#));
            let parent = &i.original;
            match i.kind {
                Capture::Filter => check.push_str(&format!(
                    " && COUNTROWS(FILTER({p}rows,[{p}full])) == COUNTROWS({parent})"
                )),
                Capture::Aggregate(name) => {
                    check.push_str(&format!(" && {name}({p}rows,[{p}full]) == ({parent})"))
                }
            }
            format!(
                r#"ADDCOLUMNS({table},"{p}full",{},"{p}v",IF(({reached})==1,{child},IF(ISBLANK({reached}),"U","X")))"#,
                i.body
            )
        } else {
            table
        };
        // Keep TOCSV outside IF. On a failed floating-point reconstruction
        // Desktop can otherwise abort the whole session with a spool error.
        format!(
            r#"VAR {p}rows = {input}
RETURN IF({check},"Y","X") & TOCSV(SELECTCOLUMNS({p}rows{fields},"{p}end","!"),{limit},"|",FALSE())"#
        )
    }

    pub fn decode(
        &self,
        packet: &Value,
        count: &Value,
        display: Display<'_>,
        label: &str,
        node: &NodeId,
    ) -> Result<(ResultSet, ProbeRows)> {
        let Display {
            limit,
            checked,
            inner,
        } = display;
        let Value::Integer(n) = count else {
            return Err(incomplete());
        };
        let row_count = u64::try_from(*n).map_err(|_| incomplete())?;
        let expected = if checked {
            row_count
        } else {
            row_count.min(u64::from(limit))
        };
        let mut columns: Vec<_> = self
            .keys
            .iter()
            .map(|k| Column {
                name: k.label.clone(),
                node_id: None,
            })
            .collect();
        if self.iteration.is_some() {
            columns.push(Column {
                name: if inner.is_empty() {
                    label.into()
                } else {
                    format!("{label}.body")
                },
                node_id: inner.is_empty().then(|| node.clone()),
            });
        }
        let Value::String(packet) = packet else {
            return Err(incomplete());
        };
        if packet.starts_with('X') {
            return Err(error(
                "probe-recombination",
                "The captured rows did not reconstruct the iterator or its count.",
            ));
        }
        let text = packet.strip_prefix('Y').ok_or_else(incomplete)?;
        let mut rows = vec![];
        let mut info = ProbeRows {
            row_count,
            limit,
            truncated: row_count > u64::from(limit),
            skipped: vec![],
            children: (!inner.is_empty()).then(Vec::new),
        };
        let mut seen = 0;
        for record in text.split_terminator('\n') {
            seen += 1;
            let show = seen <= u64::from(limit);
            let mut fields = record.strip_suffix("|!").ok_or_else(incomplete)?;
            if let Some((next, rest)) = inner.split_first() {
                let (parent, child) = fields.rsplit_once('|').ok_or_else(incomplete)?;
                fields = parent;
                let bag = if child == "U" {
                    ProbeChildren::Skipped
                } else {
                    let (n, packet) = child.split_once(':').ok_or_else(incomplete)?;
                    let (data, rows) = next.decode(
                        &Value::String(unpack(packet, inner.len())),
                        &Value::Integer(n.parse().map_err(|_| incomplete())?),
                        Display {
                            limit,
                            checked: true,
                            inner: rest,
                        },
                        label,
                        node,
                    )?;
                    info.truncated |= rows.truncated;
                    ProbeChildren::Reached { data, rows }
                };
                if show {
                    info.children.as_mut().unwrap().push(bag);
                }
            }
            let mut row = Vec::new();
            let mut skipped = false;
            for (index, field) in fields.split('|').enumerate() {
                if field == "U" {
                    if checked && self.scalar() && inner.is_empty() && index == self.keys.len() {
                        skipped = true;
                        continue;
                    }
                    return Err(error(
                        "probe-unreached",
                        "The selected branch did not run on every displayed row.",
                    ));
                }
                let value = decode(field)
                    .filter(|v| self.keys.get(index).and_then(|k| k.kind).is_none_or(|kind| matches_type(v, kind)))
                    .ok_or_else(|| error(
                        "probe-encoding",
                        "Cannot decode a row value exactly. Unsupported type, precision, length or invalid packet.",
                    ))?;
                row.push(value);
            }
            if row.len() + usize::from(skipped) != columns.len() || seen > expected {
                return Err(incomplete());
            }
            if show {
                if skipped {
                    info.skipped.push(row);
                } else {
                    rows.push(row);
                }
            }
        }
        if seen != expected {
            return Err(incomplete());
        }
        Ok((ResultSet { columns, rows }, info))
    }
}

pub(super) struct Display<'a> {
    pub limit: u32,
    pub checked: bool,
    pub inner: &'a [&'a Source],
}

fn incomplete() -> Box<Diagnostic> {
    error(
        "probe-row-count",
        "Missing or incomplete row packet, or inconsistent engine count.",
    )
}

// FORMAT rounds doubles, and Power BI may coalesce case variants in a text
// column. Encode before materialization, using only small integer limbs for
// doubles and ordinal character codes for text. Unknowns never become blanks.
pub(super) fn encode(p: &str, expr: &str, kind: Option<DataType>) -> String {
    use DataType::*;
    let mut s = format!("VAR {p}x = ({expr}) RETURN SWITCH(TRUE(),ISBLANK({p}x),\"B\"");
    for (ty, test, result) in [
        (Int64, "ISINT64", r#""I"&FORMAT(@x,"0","en-US")"#),
        (Decimal, "ISCURRENCY", r#""C"&FORMAT(@x,"0.0000","en-US")"#),
        (Boolean, "ISLOGICAL", r#"IF(@x,"T","F")"#),
        (
            DateTime,
            "ISDATETIME",
            r#"IF(CONVERT(@x,DOUBLE)-CONVERT(DATE(YEAR(@x),MONTH(@x),DAY(@x))+TIME(HOUR(@x),MINUTE(@x),SECOND(@x)),DOUBLE)==0,"D"&FORMAT(@x,"yyyy-mm-dd\Thh:nn:ss","en-US"),"X")"#,
        ),
        (
            Double,
            "ISDOUBLE",
            r#"VAR @n=CONVERT(@x,DOUBLE) RETURN IF(@n==0,"R0:0:0",
VAR @e=INT(LOG(ABS(@n),2))-52
VAR @m=@n/POWER(2,@e)
VAR @h=INT(@m/67108864)
VAR @l=@m-@h*67108864
RETURN IF(@m-(@h*67108864+INT(@l))==0,"R"&FORMAT(@h,"0","en-US")&":"&FORMAT(@l,"0","en-US")&":"&FORMAT(@e,"0","en-US"),"X"))"#,
        ),
        (
            String,
            "ISTEXT",
            r#"IF(LEN(@x)>512,"X","S"&FORMAT(LEN(@x),"0","en-US")&":"&CONCATENATEX(SELECTCOLUMNS(GENERATESERIES(1,LEN(@x)),"@pos",[Value]),FORMAT(UNICODE(MID(@x,[@pos],1)),"0","en-US"),".",[@pos],ASC))"#,
        ),
    ] {
        if kind.is_none_or(|k| k == ty) {
            s.push_str(&format!(",{test}({p}x),{}", result.replace('@', p)));
        }
    }
    s.push_str(",\"X\")");
    s
}

fn decode(field: &str) -> Option<Value> {
    let (tag, raw) = field.split_at_checked(1)?;
    Some(match tag {
        "B" if raw.is_empty() => Value::Blank,
        "T" | "F" if raw.is_empty() => Value::Boolean(tag == "T"),
        "I" => Value::Integer(raw.parse().ok()?),
        "C" => {
            let (whole, frac) = raw.split_once('.')?;
            if whole.trim_start_matches('-').is_empty()
                || frac.len() != 4
                || !frac.bytes().all(|c| c.is_ascii_digit())
            {
                return None;
            }
            Value::Currency(format!("{whole}{frac}").parse().ok()?)
        }
        "D" if raw.len() == 19
            && raw.bytes().zip(b"0000-00-00T00:00:00").all(|(c, &m)| {
                if m == b'0' {
                    c.is_ascii_digit()
                } else {
                    c == m
                }
            }) =>
        {
            Value::DateTime(raw.into())
        }
        "S" => {
            let (len, codes) = raw.split_once(':')?;
            let len: usize = len.parse().ok()?;
            let mut text = String::new();
            if !codes.is_empty() {
                for code in codes.split('.') {
                    text.push(char::from_u32(code.parse().ok()?)?);
                }
            }
            if len > 512 || text.encode_utf16().count() != len {
                return None;
            }
            Value::String(text)
        }
        "R" => {
            let mut parts = raw.split(':');
            let hi: i32 = parts.next()?.parse().ok()?;
            let lo: i32 = parts.next()?.parse().ok()?;
            let exponent: i32 = parts.next()?.parse().ok()?;
            if parts.next().is_some() || !(-1022..=971).contains(&exponent) {
                return None;
            }
            let mantissa = (i64::from(hi) << 26) + i64::from(lo);
            if raw != "0:0:0" && !(1 << 52..1 << 53).contains(&mantissa.abs()) {
                return None;
            }
            Value::Double(mantissa as f64 * 2f64.powi(exponent))
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_preserve_exact_units_text_and_binary_fractions() {
        for (wire, value) in [
            ("B", Value::Blank),
            ("S0:", Value::String(String::new())),
            (
                "S8:120.44.34.121.34.13.10.122",
                Value::String("x,\"y\"\r\nz".into()),
            ),
            ("I9007199254740993", Value::Integer(9007199254740993)),
            ("C-0.0001", Value::Currency(-1)),
            ("C922337203685477.5807", Value::Currency(i64::MAX)),
            (
                "D2025-05-03T01:02:03",
                Value::DateTime("2025-05-03T01:02:03".into()),
            ),
            ("R89478485:22369621:-54", Value::Double(1.0 / 3.0)),
            ("R-89478486:44739243:-54", Value::Double(-1.0 / 3.0)),
        ] {
            assert_eq!(decode(wire), Some(value));
        }
        for bad in [
            "",
            "S2:65",
            "S1:55296",
            "I9223372036854775808",
            "C1.23",
            "C1,2345",
            "C922337203685477.5808",
            "D2025-01-01",
            "R0:0:1",
            "R1:1:-2000",
            "X",
        ] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }
}
