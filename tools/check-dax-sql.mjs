// Project the pinned public suite into the checker's input, not engine values.
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const pin = "5a1a3d8e57f27f9770c0a54642ebe1e8609f4398";
const cwd = resolve(process.argv[2]);
const git = (...args) => execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
if (git("rev-parse", "HEAD") !== pin || git("status", "--porcelain", "--", "conformance")) {
  throw new Error(`Expected clean conformance/ at ${pin}`);
}
const { loadGoldens, loadQueries, readBim } = await import(
  pathToFileURL(resolve(cwd, "conformance/tools/suite.mjs"))
);

const quote = name => `'${name.replaceAll("'", "''")}'`;
function table({ name, columns = [], calendars = [], measures = [] }) {
  const lines = [`table ${quote(name)}`];
  for (const column of columns) {
    lines.push(`\tcolumn ${quote(column.name)}`, `\t\tdataType: ${column.dataType ?? "string"}`);
  }
  for (const calendar of calendars) {
    lines.push(`\tcalendar ${quote(calendar.name)}`);
    for (const group of calendar.calendarColumnGroups) {
      lines.push("\t\tcalendarColumnGroup" + (group.timeUnit ? ` = ${group.timeUnit}` : ""));
      if (group.primaryColumn) lines.push(`\t\t\tprimaryColumn: ${quote(group.primaryColumn)}`);
      for (const name of group.associatedColumns ?? []) lines.push(`\t\t\tassociatedColumn: ${quote(name)}`);
      for (const name of group.columns ?? []) lines.push(`\t\t\tcolumn: ${quote(name)}`);
    }
  }
  for (const measure of measures) {
    const body = [measure.expression].flat().join("\n").replaceAll("\n", "\n\t\t\t");
    lines.push(`\tmeasure ${quote(measure.name)} =`, `\t\t\t${body}`);
  }
  return lines.join("\n");
}

const queries = loadQueries().filter(q => !q.sql);
for (const model of new Set(queries.map(q => q.model))) {
  const tmdl = readBim(model).model.tables.map(table).join("\n");
  console.log(JSON.stringify({ model, tmdl }));
  const families = new Map();
  for (const q of queries.filter(q => q.model === model)) {
    if (!families.has(q.family)) families.set(q.family, loadGoldens(model, q.family));
    const result = families.get(q.family)[q.id];
    const id = `${model}/${q.family}/${q.id}`;
    if (result?.hash !== q.hash) throw new Error(`Stale or absent result: ${id}`);
    console.log(JSON.stringify({ id, accepted: !result.error, dax: q.dax }));
  }
}
