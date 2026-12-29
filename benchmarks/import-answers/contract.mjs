// Diagnostic only. The upstream row comparator discards types and tolerates numeric drift.
import { readFileSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { gunzipSync } from 'node:zlib';

const [checkout, directory, answers] = process.argv.slice(2);
const { sameRows } = await import(pathToFileURL(resolve(checkout, 'conformance/tools/rows.mjs')));
const records = gunzipSync(readFileSync(answers ?? new URL('./answers.jsonl.gz', import.meta.url)))
  .toString().trimEnd().split('\n').map(line => JSON.parse(line));
const local = {};
for (const f of readdirSync(directory).filter(f => f.endsWith('.run.json')))
  Object.assign(local, JSON.parse(readFileSync(join(directory, f))));

function value(v, type) {
  if (v === null) return null;
  if (typeof v === 'object') return value(v.text, v.type);
  if (['VARCHAR', 'String'].includes(type)) return v;
  if (['BOOLEAN', 'Boolean'].includes(type)) return v === 'true';
  if (['DATE', 'TIMESTAMP', 'DateTime'].includes(type)) return v.slice(0, 19).replace(/ 00:00:00$/, '');
  if (['NaN', 'Infinity', '-Infinity'].includes(v)) return v;
  if (['Int64', 'BIGINT', 'HUGEINT'].includes(type) && !Number.isSafeInteger(Number(v))) return BigInt(v);
  if (!Number.isFinite(Number(v))) throw Error(`Unknown scalar: ${type}`);
  return Number(v);
}

const rows = t => t.rows.map(row => row.map((v, i) => value(v, t.types[i])));
const counts = {};
for (const { id, hash, group, ordered, answer } of records) {
  const got = local[id];
  if (got?.hash !== hash) throw Error(`Missing or stale: ${id}`);
  const error = got.refused ?? got.error;
  const match = answer.error ? !!error && !/^ERROR: .*does not work yet|^(INPUT|TOO_LARGE|CATALOG|ETIMEOUT): |^timeout/i.test(error) :
    !error && got.results.length === answer.results.length && got.results.every((t, i) =>
      t.columns.length === answer.results[i].columns.length && sameRows(rows(t), rows(answer.results[i]), ordered));
  const verdict = match ? 'match' : error ? 'refused' : 'wrong';
  (counts[group] ??= { match: 0, wrong: 0, refused: 0 })[verdict]++;
  if (!match) console.log(verdict, group, id);
}
console.log(JSON.stringify(counts));
if (Object.values(counts).some(c => c.wrong || c.refused)) process.exitCode = 1;
