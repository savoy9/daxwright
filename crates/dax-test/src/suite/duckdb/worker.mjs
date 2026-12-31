// One process per batch or MCP session. Only packages are cached on disk.
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, renameSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const clock = () => performance.now();
const started = clock();

class Refusal extends Error {}
function refuse(reason) { throw new Refusal(reason); }

async function install() {
    const revision = 'd1382d35253900de7eca7dfc08de519541aaf56a';
    const home = process.env.DAXWRIGHT_DUCKDB_HOME;
    const target = join(home, `dax-sql-${revision}-duckdb-2.0.1-r.2-${process.platform}-${process.arch}`);
    if (!existsSync(target)) {
        console.log(JSON.stringify('stage'));
        const { value, done } = await lines.next();
        if (done) refuse('DuckDB installation cancelled.');
        const staging = mkdtempSync(join(JSON.parse(value), 'install-'));
        try {
            const args = ['install', '--ignore-scripts', '--no-audit', '--no-fund', '--no-save',
                '--no-package-lock', '--prefix', '.', '@duckdb/node-api@2.0.1-r.2'];
            const windows = process.platform === 'win32';
            const npm = spawnSync(windows ? 'cmd.exe' : 'npm', windows ? ['/d', '/c', 'npm', ...args] : args,
                { cwd: staging, timeout: 90000 });
            if (npm.status !== 0) refuse('Cannot install DuckDB. Check npm, the configured registry and platform support.');
            // Fetch only the tested revision, without installing the conformance data.
            const compiler = join(staging, 'node_modules', 'dax-sql');
            mkdirSync(compiler);
            for (const command of [
                ['init', '--quiet'],
                ['-c', 'fetch.fsckObjects=true', 'fetch', '--quiet', '--no-tags', '--depth=1',
                    'https://github.com/djouallah/dax-sql.git', revision],
                ['checkout', '--quiet', revision, '--', 'src', 'package.json', 'LICENSE'],
            ]) {
                const git = spawnSync('git', command, { cwd: compiler, timeout: 60000,
                    env: { ...process.env, GIT_TERMINAL_PROMPT: '0' } });
                if (git.status !== 0) refuse('Cannot install pinned dax-sql. Check Git and access to the compiler repository or mirror.');
            }
            rmSync(join(compiler, '.git'), { recursive: true });
            try { renameSync(staging, target); }
            catch (e) { if (!existsSync(target)) throw e; }
        } finally {
            rmSync(staging, { recursive: true, force: true });
        }
    }
    return join(target, 'node_modules');
}

let DuckDBInstance, createCompiler;
async function start(timing) {
    timing.node = started;
    const modules = await install();
    const installed = clock();
    timing.install = installed - started;
    const path = (...parts) => pathToFileURL(join(modules, ...parts)).href;
    ({ createCompiler } = await import(path('dax-sql', 'src', 'index.js')));
    const loaded = clock();
    timing.compiler = loaded - installed;
    ({ DuckDBInstance } = await import(path('@duckdb', 'node-api', 'lib', 'index.js')));
    timing.library = clock() - loaded;
}

async function database(timing) {
    const begin = clock();
    const instance = await DuckDBInstance.create(':memory:', {
        threads: '4', memory_limit: '2GB', enable_external_access: 'false',
        allow_unsigned_extensions: 'false', max_temp_directory_size: '0B',
    });
    const db = await instance.connect();
    timing.database = clock() - begin;
    return { instance, db, previous: new Map() };
}

const ident = x => `"${x.replaceAll('"', '""')}"`;
const literal = x => `'${String(x).replaceAll("'", "''")}'`;
const sqlTypes = { integer: 'BIGINT', currency: 'DECIMAL(19,4)', double: 'DOUBLE',
    string: 'VARCHAR', boolean: 'BOOLEAN', dateTime: 'TIMESTAMP' };
const resultTypes = new Map(Object.entries(sqlTypes).map(([k, v]) => [v, k]));
resultTypes.set('DATE', 'dateTime');
for (const type of ['TINYINT', 'SMALLINT', 'INTEGER', 'HUGEINT', 'UBIGINT']) resultTypes.set(type, 'integer');

function fieldSQL({ kind, value }) {
    if (kind === 'blank') return 'NULL';
    if (kind === 'currency') {
        const n = value.replace('-', '').padStart(5, '0');
        return `${value.startsWith('-') ? '-' : ''}${n.slice(0, -4)}.${n.slice(-4)}`;
    }
    return literal(value);
}

// Same coprime stride and precedence as helper/Recipe.cs: planted > blank > hot > bucket.
function generated(column, index, seed) {
    const count = column.count ?? column.values.length;
    const gcd = (a, b) => b ? gcd(b, a % b) : a;
    let stride = 7919 + 2 * index;
    while (gcd(stride, count) !== 1) stride += 2;
    let bucket = `((i * ${stride} + ${seed + 104729 * index}) % ${count})`;
    if (column.hotEvery) bucket = `IF(i % ${column.hotEvery} = 0, 0, ${bucket})`;
    function cell(v, delta) {
        if (v === null) return 'NULL';
        switch (column.type) {
            case 'string': return literal(v);
            case 'integer': return `(${literal(v)}::BIGINT + ${delta})`;
            case 'currency': return `((${literal(v)}::BIGINT + ${delta}) * 0.0001)::DECIMAL(19,4)`;
            case 'dateTime': return `(${literal(v)}::DATE + (${delta})::INTEGER)::TIMESTAMP`;
            default: refuse('Unsupported recipe value.');
        }
    }
    let expr = column.values ? `[${column.values.map(literal)}][1 + ${bucket}]` : cell(column.min, bucket);
    if (column.blankEvery) expr = `IF(i % ${column.blankEvery} = 0, NULL, ${expr})`;
    for (const p of column.set) expr = `IF(i = ${p.row}, ${cell(p.value, '0')}, ${expr})`;
    return `${expr} AS ${ident(column.name)}`;
}

async function load({ fixtures, recipe, model }, { db, previous }) {
    const inputs = recipe?.tables ?? fixtures.tables;
    const names = new Set(inputs.map(t => t.name));
    for (const t of model.tables) {
        if (!t.dax && !t.calculationGroup && !names.has(t.name)) refuse('Local model is missing a physical input.');
    }
    for (const name of previous.keys()) {
        if (!names.has(name)) {
            await db.run(`DROP TABLE ${ident(name)}`);
            previous.delete(name);
        }
    }
    const empty = [];
    for (const t of inputs) {
        const signature = JSON.stringify([recipe?.seed, t.columns, t.rows]);
        if (previous.get(t.name) === signature) continue;
        const create = `CREATE OR REPLACE TABLE ${ident(t.name)}`;
        if (recipe) {
            const columns = t.columns.map((c, i) => generated(c, i + 1, recipe.seed));
            await db.run(`${create} AS SELECT ${['i AS RowId', ...columns]} FROM range(1, ${t.rows + 1}) r(i)`);
        } else {
            const ddl = `${create} (${t.columns.map(c => `${ident(c.name)} ${sqlTypes[c.type]}`)})`;
            if (t.rows.length === 0) empty.push(ddl);
            else await db.run(ddl);
            for (let i = 0; i < t.rows.length; i += 1024) {
                const batch = t.rows.slice(i, i + 1024).map(row => `(${row.map(fieldSQL)})`);
                await db.run(`INSERT INTO ${ident(t.name)} VALUES ${batch}`);
            }
        }
        previous.set(t.name, signature);
    }
    // Keep every physical table available to the compiler, with one trip to
    // DuckDB for all the empty schemas. A failed load discards this worker.
    if (empty.length) await db.run(empty.join(';'));
}

function numeric(x, source, kind) {
    // Preserve fixed-point units. Never round a fraction to satisfy an expectation.
    const scale = kind === 'currency' ? 10000 : 1;
    const lossy = () => refuse(`Cannot convert ${source} to ${kind} without losing precision.`);
    if (source === 'double') {
        if (kind === 'double') return { kind, value: Object.is(x, -0) ? '-0' : String(x) };
        const units = Math.round(x * scale);
        if (!Number.isSafeInteger(units) || units / scale !== x) lossy();
        x = BigInt(units);
    } else {
        const units = source === 'currency' ? x.value : BigInt(x);
        const divisor = source === 'currency' ? 10n ** BigInt(x.scale) : 1n;
        if (kind === 'double') {
            const n = Number(units) / Number(divisor);
            if (!Number.isSafeInteger(Number(units)) || BigInt(Math.round(n * Number(divisor))) !== units) lossy();
            return { kind, value: String(n) };
        }
        if ((units * BigInt(scale)) % divisor !== 0n) lossy();
        x = units * BigInt(scale) / divisor;
    }
    if (x < -9223372036854775808n || x > 9223372036854775807n) lossy();
    return { kind, value: String(x) };
}

function typed(x, source, kind) {
    if (x === null) return { kind: 'blank' };
    switch (kind) {
        case 'boolean': case 'string': return { kind, value: x };
        case 'integer': case 'double': case 'currency': return numeric(x, source, kind);
        case 'dateTime': {
            let value = String(x).replace(' ', 'T');
            if (value.length === 10) value += 'T00:00:00';
            if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,6})?$/.test(value))
                refuse('Unsupported date representation.');
            const [seconds, digits = ''] = value.split('.');
            const fraction = Number('0.' + digits) * 300;
            if (Math.abs(fraction - Math.round(fraction)) > 0.000101)
                refuse('Timestamp is not on a Power BI clock tick.');
            // Match chrono's %.f used by the XMLA provider: whole milliseconds or microseconds.
            if (digits) value = seconds + '.' + digits.padEnd(digits.length <= 3 ? 3 : 6, '0');
            return { kind, value };
        }
        default: refuse('Unknown local result type.');
    }
}

function guard(expressions, physicalDates) {
    let readsDate = false;
    const text = expressions.map(expr => {
        const code = expr.replace(/"(?:[^"]|"")*"|'(?:[^']|'')*'|\[(?:[^\]]|\]\])*\]|\/\*[\s\S]*?\*\/|(?:\/\/|--)[^\n]*/g, token => {
            if (!token.startsWith('[')) return ' ';
            if (physicalDates.has(token.slice(1, -1).replaceAll(']]', ']').toLowerCase())) readsDate = true;
            return '[]';
        });
        // Only folded DATE offsets (including DATE + TIME) have been verified.
        const dynamicDate = /\bDATE\b/i.test(code) && code.includes('[]');
        const otherTime = /\bDATETIME\b/i.test(code) || (/\bTIME\b/i.test(code) && !/\bDATE\b/i.test(code));
        if (/[+-]/.test(code) && (dynamicDate || otherTime))
            refuse('Date arithmetic may use different clock ticks.');
        return code;
    }).join('\n');
    if (/\b(USERNAME|USERPRINCIPALNAME|USEROBJECTID|NOW|TODAY|UTCNOW|UTCTODAY|RAND|RANDBETWEEN|COLUMNSTATISTICS|INFO\.[\w.]+)\s*\(/i.test(text))
        refuse('Identity, clock, random and metadata queries require Power BI.');
    // MIN and the offset may be in different definitions, or hidden by a comparison.
    if (readsDate && /\bMIN\s*\(/i.test(text) && /[+-]/.test(text))
        refuse('Date arithmetic on a physical MIN may use different clock ticks.');
    return text;
}

function* planNodes(plan) {
    const nodes = new Set([plan]);
    for (const node of nodes) {
        yield node;
        // Lineage can point back to a table already visited.
        for (const child of Object.values(node)) {
            if (child && typeof child === 'object') nodes.add(child);
        }
    }
}

function inspectPlan(compiler, dax, code) {
    if (/\bDATE\s*\(/i.test(code) && /[+-]/.test(code)) {
        // A table-only offset like COUNTROWS(T)/1000000 has no column
        // reference. Inspect what remains after constant folding.
        for (const node of planNodes(compiler.plan(dax))) {
            if (node.k === 'pop' && node.name === 'add_microseconds')
                refuse('Date arithmetic may use different clock ticks.');
        }
    }
    if (!/\/|\bDIVIDE\s*\(/i.test(code)) return;
    // Inspect division after measure expansion but before arithmetic optimization.
    for (const node of planNodes(compiler.plan(dax, { optimize: false }))) {
        if (node.k !== 'fn') continue;
        const arg = node.a[0];
        if (node.name === 'divide' && arg.t === 'decimal' && node.a[2]?.t === 'double') {
            const [, divisor, alternative] = node.a;
            const unused = divisor.k === 'lit' && typeof divisor.v === 'number' && divisor.v !== 0;
            if (!unused && (alternative.k !== 'lit' || Math.abs(alternative.v) >= 2 ** 63 / 10000))
                refuse('Cannot verify the currency range of the DIVIDE alternative locally.');
        }
        // cydiv and cydivide now return ticks. A quotient widened before
        // conversion to currency can still lose precision inside a comparison.
        if (node.name === 'currency' && (arg.op === 'div' || arg.name === 'divide'))
            refuse('Cannot verify currency division precision locally.');
    }
}

let batch, pinned;
async function run(input) {
    const timing = { compile: 0, query: 0 };
    if (!DuckDBInstance) await start(timing);
    const state = input.isolated ? await database(timing) : (batch ??= await database(timing));
    try {
        const begin = clock();
        if (input.resume) {
            if (!pinned) refuse('Missing mutation fixture.');
            input.plan = pinned;
        } else {
            await load(input, state);
            input.plan = prepare(input);
            if (input.pin) pinned = input.plan;
        }
        timing.load = clock() - begin;
        return await query(input, state.db, timing);
    } finally {
        if (input.isolated) {
            state.db.disconnectSync();
            state.instance.closeSync();
        }
    }
}

function prepare({ model, semantics }) {
    const compiler = createCompiler(model, { semantics, columnNames: 'dax', castOutput: false });
    const physicalDates = new Set(model.tables.filter(t => !t.dax).flatMap(t => t.columns
        .filter(c => !c.dax && c.type === 'datetime').map(c => c.name.toLowerCase())));
    const bodies = model.tables.flatMap(t => [t.dax, ...t.measures.map(m => m.dax), ...t.columns.map(c => c.dax),
        ...t.calculationGroup?.items.map(i => i.dax) ?? [], t.calculationGroup?.noSelection, t.calculationGroup?.multipleOrEmpty]).filter(Boolean);
    return { compiler, physicalDates, bodies };
}

async function query(input, db, timing) {
    const { compiler, physicalDates, bodies } = input.plan;
    const answers = [];
    let remaining = input.maxRows;
    for (const [index, dax] of input.queries.entries()) {
        let phase = 'compile';
        const { refusal, errors } = input.checks[index];
        try {
            const code = guard([...bodies, dax], physicalDates);
            if (refusal) refuse(refusal);
            const begin = clock();
            inspectPlan(compiler, dax, code);
            const part = compiler.compile(dax);
            const compiled = clock();
            timing.compile += compiled - begin;
            phase = 'execute';
            const r = await db.streamAndReadUntil(part.sql, remaining + 1);
            timing.query += clock() - compiled;
            try {
                if (r.currentRowCount > remaining) {
                    remaining = 0;
                    answers.push({ rowLimit: 'Local row budget exceeded.' });
                    continue;
                }
                remaining -= r.currentRowCount;
                const columns = r.columnNames().map(name => ({ name }));
                const sources = r.columnTypes().map(String).map(t => {
                    if (t === '"NULL"') return 'blank';
                    return t.startsWith('DECIMAL(') ? 'currency' : resultTypes.get(t);
                });
                if (sources.some(t => !t) || new Set(columns.map(c => c.name)).size !== columns.length)
                    refuse('Unsupported or ambiguous result schema.');
                const schema = input.schemas[index];
                const numbers = ['integer', 'double', 'currency'];
                const types = sources.map((source, i) => {
                    const name = columns[i].name;
                    const target = typeof schema === 'string' ? schema : schema && Object.hasOwn(schema, name) ? schema[name] : null;
                    // A SQLNULL column contains only blanks and carries no physical value type.
                    if (source === 'blank') return target ?? 'variant';
                    if (target === 'variant') return target;
                    if (numbers.includes(source) && numbers.includes(target)) return target;
                    return source;
                });
                const rows = r.getRows().map(row => row.map((v, i) => {
                    // Currency division can produce a lossy DOUBLE even without a typed expectation.
                    if (v !== null && sources[i] === 'double' && part.columns[i].type === 'decimal' && types[i] !== 'currency')
                        numeric(v, 'double', 'currency');
                    return typed(v, sources[i], types[i] === 'variant' ? sources[i] : types[i]);
                }));
                answers.push({ data: { set: { columns, rows }, types } });
            } finally { r.closeSync(); }
        } catch (e) {
            // Even unoptimized plans contain compiler-generated errors. Only
            // literal messages from explicit DAX ERROR calls can be compared.
            const message = /^Invalid Input Error: (.+)$/.exec(e.message)?.[1];
            if (phase === 'execute' && message && errors.includes(message))
                answers.push({ rejected: message });
            else answers.push({ refused: e instanceof Refusal ? e.message :
                phase === 'compile' ? 'dax-sql could not compile the DAX.' : 'DuckDB could not execute the compiled query.' });
        }
    }
    if (process.env.DAXWRIGHT_DUCKDB_TIMINGS === '1') console.error(JSON.stringify(timing));
    return { answers };
}

const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
for await (const line of lines) {
    try { console.log(JSON.stringify(await run(JSON.parse(line)))); }
    catch (e) {
        console.log(JSON.stringify({ error: e instanceof Refusal ? e.message :
            DuckDBInstance ? 'Cannot load the synthetic DuckDB model.' : 'Cannot start DuckDB. Check Node, npm, Git and the package cache.' }));
        break;
    }
}
