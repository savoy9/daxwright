import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { deflateRawSync } from 'node:zlib';

const revision = '5a1a3d8e57f27f9770c0a54642ebe1e8609f4398';
const seed = '20261229';
const [root, output, action, compiler = root] = process.argv.slice(2);
if (!['prepare', 'run'].includes(action)) throw Error('Expected CORPUS OUTPUT prepare|run [COMPILER]');
const git = (...args) => execFileSync('git', ['-C', root, ...args], { encoding: 'utf8' }).trim();
if (git('rev-parse', 'HEAD') !== revision || git('status', '--porcelain', '--', 'conformance'))
  throw Error('Use the pinned checkout with unmodified conformance inputs');
const load = path => import(pathToFileURL(resolve(root, path)));
const { loadQueries, modelDir, loadGoldens } = await load('conformance/tools/suite.mjs');
const { parseCsv } = await load('conformance/tools/csv.mjs');
const { ordered } = await load('conformance/tools/rows.mjs');
const { engine } = await load('conformance/engines/dax-sql/db.mjs');
const { COMPILER } = await import(pathToFileURL(resolve(compiler, 'src/options.js')));
const flag = 'semantics' in COMPILER ? 'semantics' : 'storageMode';
if (!(flag in COMPILER)) throw Error('Use a compiler checkout with Import support');
const e = await engine(compiler);
process.env.DAXSQL_THREADS = '2';
mkdirSync(output, { recursive: true });

// Keep the CSV lexemes through JSON, including quoted empty fields and integers past 2^53.
function partition(table, rows) {
  const types = { int64: 'Int64.Type', decimal: 'Currency.Type', double: 'type number',
    dateTime: 'type datetime', string: 'type text', boolean: 'type logical' };
  const data = deflateRawSync(JSON.stringify(rows)).toString('base64');
  const names = table.columns.filter(c => !c.type || c.type === 'data');
  const name = c => `"${c.sourceColumn.replaceAll('"', '""')}"`;
  const conversions = names.map(c => `{${name(c)}, ${types[c.dataType]}}`);
  const expression = `let
    rows = Json.Document(Binary.Decompress(Binary.FromText("${data}", BinaryEncoding.Base64), Compression.Deflate)),
    raw = Table.FromRows(rows, {${names.map(name)}})
in Table.TransformColumnTypes(raw, {${conversions}}, "en-US")`;
  return { name: table.name, mode: 'import', source: { type: 'm', expression } };
}

function importModel(bim, dir) {
  const database = structuredClone(bim);
  for (const t of database.model.tables) {
    const src = t.partitions[0].source;
    if (src.type !== 'entity') continue;
    const text = readFileSync(join(dir, 'data', `${src.entityName}.csv`), 'utf8');
    const { columns, rows } = parseCsv(text, () => 'string');
    if (JSON.stringify(columns) !== JSON.stringify(t.columns.map(c => c.sourceColumn)))
      throw Error(`CSV columns differ for ${t.name}`);
    t.partitions = [partition(t, rows)];
  }
  return database;
}

const options = {
  columnNames: 'dax', user: 'oracle@dax-sql.invalid', userObjectId: '00000000-0000-0000-0000-000000000000',
  castOutput: { int: x => `CAST(${x} AS BIGINT)`, decimal: x => `CAST(${x} AS DECIMAL(19,4))`,
    double: x => `CAST(${x} AS DOUBLE)` },
};

function compile(c, dax) {
  try {
    return { sql: c.compileAll(dax).map(p => p.sql) };
  } catch (err) {
    if (err.name !== 'DaxError') throw err;
    return { refused: `${err.code}: ${err.message.split('\n')[0]}` };
  }
}

async function execute(con, plan) {
  if (plan.refused) return plan;
  const results = [];
  for (const sql of plan.sql) {
    try {
      const r = await con.runAndReadAll(sql);
      const types = r.columnTypes().map(String);
      results.push({ columns: r.columnNames(), types,
        rows: r.getRows().map(row => row.map((x, i) => {
          if (x === null) return null;
          if (types[i] !== 'VARIANT') return String(x);
          return x.value === null ? null : { type: String(x.type), text: String(x.value) };
        })) });
    } catch (err) {
      if (!err.message.startsWith('Invalid Input Error:')) throw err;
      return { error: err.message.split('\n')[0] };
    }
  }
  return { results };
}

for (const model of ['limits', 'features', 'contoso', 'edges', 'aac']) {
  const dir = modelDir(model);
  const db = await e.database(join(dir, 'model.bim'), join(dir, 'data'));
  const check = e.createCompiler(db.model).trailingSpacesCheck();
  const flags = check.columns.length ? (await db.con.runAndReadAll(check.sql)).getRowsJS()[0] : [];
  const padded = new Set(check.columns.filter((_, i) => flags[i]).map(c => c.key));
  const compilers = new Map(), goldens = new Map(), queries = [], answers = {};
  for (const q of loadQueries({ model })) {
    if (q.sql) continue;
    if (!goldens.has(q.family)) goldens.set(q.family, loadGoldens(model, q.family));
    const gold = goldens.get(q.family)[q.id];
    const id = `${model}/${q.family}/${q.id}`;
    if (gold?.hash !== q.hash) throw Error(`Stale: ${id}`);
    const key = JSON.stringify(q.roles);
    if (!compilers.has(key)) {
      const opts = q.roles ? { ...options, roles: q.roles } : options;
      compilers.set(key, ['directlake', 'import'].map(mode =>
        e.createCompiler(db.model, { ...opts, [flag]: mode, trailingSpaces: c => padded.has(c.key) })));
    }
    const [directCompiler, importCompiler] = compilers.get(key);
    const imp = compile(importCompiler, q.dax);
    if (action === 'run') {
      answers[id] = { hash: q.hash, ...await execute(db.con, imp) };
      continue;
    }
    const lake = compile(directCompiler, q.dax);
    const group = imp.refused ? 'refused' : lake.refused ? 'import-only' :
      JSON.stringify(lake.sql) === JSON.stringify(imp.sql) ? 'same' : 'changed';
    queries.push({ id, hash: q.hash, roles: q.roles ?? [], dax: q.dax, ordered: ordered(q.dax), group });
  }
  const same = queries.filter(q => q.group === 'same');
  const rank = q => createHash('sha256').update(`${seed}:${q.id}`).digest('hex');
  for (const family of Object.values(Object.groupBy(same, q => q.id.split('/')[1]))) {
    family.sort((a, b) => rank(a).localeCompare(rank(b)));
    for (const q of family.slice(0, Math.ceil(family.length / 10))) q.sample = true;
  }
  if (action === 'prepare') {
    console.log(model, queries.length, 'same', same.length, 'sample', same.filter(q => q.sample).length,
      'changed', queries.filter(q => q.group === 'changed').length,
      'import-only', queries.filter(q => q.group === 'import-only').length,
      'refused', queries.filter(q => q.group === 'refused').length);
  } else console.log(model, Object.keys(answers).length);
  const data = action === 'prepare' ? { revision, seed, database: importModel(db.bim, dir), queries } : answers;
  writeFileSync(join(output, `${model}.${action}.json`), JSON.stringify(data));
  db.con.closeSync();
}

await keyEdits();

async function keyEdits() {
  const { tmslToModel } = await import(pathToFileURL(resolve(compiler, 'formats/tmsl.js')));
  const con = await (await e.DuckDBInstance.create(':memory:')).connect();
  const column = name => ({ name, dataType: 'int64', sourceColumn: name });
  const tables = ['Dim', 'Alt', 'Fact'].map(name => ({ name, columns: [column('K')] }));
  tables[2].columns.push({ name: 'Twice', type: 'calculated', dataType: 'int64', expression: 'Fact[K] * 2' });
  const model = {
    culture: 'en-US', defaultPowerBIDataSourceVersion: 'powerBI_V3',
    tables: [...tables, {
      name: 'Derived',
      columns: [{ name: 'N', type: 'calculatedTableColumn', dataType: 'int64', sourceColumn: '[N]' }],
      partitions: [{ name: 'Derived', source: { type: 'calculated',
        expression: 'SELECTCOLUMNS(Fact, "N", Fact[Twice] + 1)' } }],
    }],
    relationships: ['Dim', 'Alt'].map(toTable => ({
      name: `to${toTable}`, fromTable: 'Fact', fromColumn: 'K', toTable, toColumn: 'K', isActive: toTable === 'Dim',
    })),
    roles: [{ name: 'Visible', modelPermission: 'read',
      tablePermissions: [{ name: 'Fact', filterExpression: 'Fact[K] = 1' }] }],
  };
  const database = { compatibilityLevel: 1604, model };
  const dax = 'EVALUATE ROW("active", COUNTROWS(VALUES(Dim[K])), "inactive", COUNTROWS(ALL(Alt)), "visible", COUNTROWS(Fact))';
  const probes = [
    ['keys', dax, []], ['rls', dax, ['Visible']],
    ['column', 'EVALUATE ROW("v", SUM(Fact[Twice]))', []],
    ['table', 'EVALUATE ROW("v", SUM(Derived[N]))', []],
    ['types', `EVALUATE ROW("s", "", "b", BLANK(), "i", 9007199254740993, "c", CURRENCY(900719925474099)+CURRENCY(0.1234),
      "d", DATE(2024,2,29), "inf", 1/0, "negative", -1/0, "nan", 0/0)`, []],
    ['error', 'EVALUATE ROW("v", ERROR("intentional import probe"))', []],
  ];
  const plans = probes.map(([, text, roles]) => compile(e.createCompiler(tmslToModel(database),
    { ...options, [flag]: 'import', roles }), text));
  for (const t of tables) await con.run(`CREATE TABLE "${t.name}" (K BIGINT); INSERT INTO "${t.name}" VALUES (1)`);
  for (const state of ['clean', 'missing', 'restored']) {
    if (state === 'missing') await con.run('INSERT INTO Fact VALUES (2)');
    if (state === 'restored') await con.run('DELETE FROM Fact WHERE K=2');
    const snapshot = structuredClone(database);
    for (const t of snapshot.model.tables.slice(0, 3)) {
      const rows = t.name === 'Fact' && state === 'missing' ? [['1'], ['2']] : [['1']];
      t.partitions = [partition(t, rows)];
    }
    const queries = probes.map(([name, text, roles]) => ({
      id: `keys/${state}/${name}`, dax: text, roles, ordered: false, group: 'synthetic',
      hash: createHash('sha256').update(JSON.stringify([snapshot, text, roles])).digest('hex'),
    }));
    const data = action === 'prepare' ? { database: snapshot, queries } : {};
    if (action === 'run') {
      for (const [i, q] of queries.entries()) data[q.id] = { hash: q.hash, ...await execute(con, plans[i]) };
    }
    writeFileSync(join(output, `keys-${state}.${action}.json`), JSON.stringify(data));
  }
  con.closeSync();
}
