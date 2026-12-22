//! Run as an example in a separate xmla-rs checkout. See crates/dax-semantics/README.md.
use std::env;
use std::error::Error;
use std::io::{self, Read};
use std::time::Duration;
use xmla_rs::{AccessToken, ConnectOptions, Connection, DiscoverRequest, Rowset, Value};

fn identifier(value: &Value) -> &str {
    let Value::Text(name) = value else {
        panic!("expected an identifier");
    };
    assert!(
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b))
    );
    name
}

fn flag(value: &Value) -> bool {
    match value {
        Value::Boolean(b) => *b,
        Value::Blank => false,
        _ => panic!("unexpected parameter flag"),
    }
}

fn project(s: &Rowset) -> Vec<String> {
    assert!((1..=1024).contains(&s.rows.len()));
    let mut lines = Vec::new();
    for row in &s.rows {
        let field = |name| &row[s.column_index(name).expect("missing function field")];
        let Value::Integer(origin @ (1 | 3 | 4)) = field("ORIGIN") else {
            panic!("unreviewed function origin");
        };
        let mut line = format!("{origin} {}", identifier(field("FUNCTION_NAME")));
        match field("PARAMETERINFO") {
            Value::Blank => {}
            Value::Table(params) if *origin != 1 => {
                for param in &params.rows {
                    let get =
                        |key| &param[params.column_index(key).expect("missing parameter field")];
                    line.push(' ');
                    line.push_str(identifier(get("NAME")));
                    if flag(get("OPTIONAL")) {
                        line.push('?');
                    }
                    if flag(get("REPEATABLE")) {
                        line.push('*');
                    }
                    match get("REPEATGROUP") {
                        Value::Blank => {}
                        Value::Integer(n) if *n > 0 => line.push_str(&n.to_string()),
                        _ => panic!("unexpected repeat group"),
                    }
                    if flag(get("SKIPPABLE")) {
                        line.push('!');
                    }
                }
            }
            _ => panic!("unexpected parameter metadata"),
        }
        lines.push(line);
    }
    lines.sort();
    lines
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut token = String::new();
    io::stdin().read_to_string(&mut token)?;
    if token.trim().is_empty() {
        return Err("expected an Azure CLI access token on stdin".into());
    }
    let options = ConnectOptions::default()
        .timeout(Duration::from_secs(10))
        .retry_time(Duration::ZERO);
    let mut connection = Connection::service(
        &env::var("WORKSPACE")?,
        &env::var("MODEL")?,
        move || Ok::<_, io::Error>(AccessToken::new(token.trim())),
        &options,
    )?;
    let lines = match env::args().nth(1).as_deref() {
        Some("functions") => {
            project(&connection.discover(&DiscoverRequest::new("MDSCHEMA_FUNCTIONS"))?)
        }
        Some("contexts") => {
            let mut facts = Vec::new();
            for query in include_str!("contexts.dax").split("-- next query") {
                let result = connection.query(query.trim())?;
                let [table] = result.rowsets.as_slice() else {
                    return Err("expected one result".into());
                };
                let [row] = table.rows.as_slice() else {
                    return Err("expected one row".into());
                };
                for (column, value) in table.columns.iter().zip(row) {
                    let name = column.name.trim_matches(['[', ']']);
                    let n = match value {
                        Value::Integer(n) => n.to_string(),
                        Value::Double(n) if n.fract() == 0.0 => n.to_string(),
                        Value::Text(s) if name == "CONCATENATEX" => s.parse::<u32>()?.to_string(),
                        _ => return Err(format!("unexpected context value for {name}").into()),
                    };
                    facts.push(format!("{name} {n}"));
                }
            }
            facts
        }
        _ => return Err("expected functions or contexts".into()),
    };
    connection.close()?;
    for line in lines {
        println!("{line}");
    }
    Ok(())
}
