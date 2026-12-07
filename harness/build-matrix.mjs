// Builds the small files in harness/build-matrix/ under every `module` x `target` setting,
// once with tsc and once with kite build, and compares each output by syntax tree with
// harness/ast-diff.mjs. kite may refuse a file or a whole setting; whatever it does write
// must be what tsc writes. Exits 1 on any difference.
//
//   node harness/build-matrix.mjs <kite-binary> <tsc-binary> <parser-dir> <work-dir>
//
// <parser-dir> holds node_modules/typescript with the JavaScript compiler API (5.x or 6.x),
// which ast-diff.mjs parses with. MATRIX_MODULES and MATRIX_TARGETS narrow the settings
// (comma-separated, "unset" leaves the option out); MATRIX_JOBS sets how many run at once.
import { execFile } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const sources = join(here, "build-matrix");
const [kite, tsc, parser, work] = process.argv.slice(2).map((p) => resolve(p));
if (!work) {
  console.error("usage: node harness/build-matrix.mjs <kite-binary> <tsc-binary> <parser-dir> <work-dir>");
  process.exit(2);
}
const list = (name, all) => (process.env[name] ? process.env[name].split(",") : all);
const modules = list("MATRIX_MODULES", ["unset", "es2015", "es6", "es2020", "es2022", "esnext", "node16", "node18", "node20", "nodenext"]);
const targets = list("MATRIX_TARGETS", ["unset", "es2022", "es2023", "es2024", "es2025", "es2026", "esnext"]);
const jobs = Number(process.env.MATRIX_JOBS) || availableParallelism();

// Never rejects: a tool that fails is an answer here, not an error.
const run = (file, args, cwd) =>
  new Promise((done) => {
    execFile(file, args, { cwd, encoding: "utf8", maxBuffer: 64 << 20 }, (error, stdout, stderr) => {
      done({ status: error ? (typeof error.code === "number" ? error.code : 1) : 0, out: `${stdout}${stderr}` });
    });
  });

const outputName = (source) => source.replace(/\.ts$/, ".js").replace(/\.mts$/, ".mjs");
const files = readdirSync(sources).filter((f) => /\.m?ts$/.test(f)).sort();

async function setting(module, target) {
  const tag = `${module}-${target}`;
  const base = join(work, tag);
  rmSync(base, { recursive: true, force: true });
  const compilerOptions = { isolatedModules: true, strict: true, rootDir: "src", outDir: "dist", skipLibCheck: true, types: [] };
  if (module !== "unset") compilerOptions.module = module;
  if (target !== "unset") compilerOptions.target = target;
  for (const tool of ["tsc", "kite"]) {
    const dir = join(base, tool);
    mkdirSync(dir, { recursive: true });
    cpSync(sources, join(dir, "src"), { recursive: true });
    writeFileSync(join(dir, "tsconfig.json"), `${JSON.stringify({ compilerOptions, include: ["src"] }, null, 2)}\n`);
    writeFileSync(join(dir, "package.json"), '{ "type": "module" }\n');
  }
  // tsc reports type errors for some constructs under some settings and still writes them.
  const checked = await run(tsc, ["-p", "."], join(base, "tsc"));
  const errors = {};
  for (const line of checked.out.split("\n")) {
    const found = line.match(/^src\/(\S+?)\(\d+,\d+\): error (TS\d+)/) ?? line.match(/^src\/(\S+?):\d+:\d+ - error (TS\d+)/);
    if (found) (errors[found[1]] ??= new Set()).add(found[2]);
  }
  // kite stops at the first file it refuses: drop that file and build again.
  const refused = new Map();
  let configRefused = null;
  for (;;) {
    const built = await run(kite, ["--quiet", "build"], join(base, "kite"));
    if (built.status === 0) break;
    const file = built.out.match(/(\/\S+?\.m?ts)(?::\d+)?: (.*)/);
    const inSrc = file && existsSync(file[1]) && relative(join(base, "kite", "src"), file[1]);
    if (!inSrc || inSrc.startsWith("..") || refused.has(inSrc)) {
      configRefused = built.out.trim().split("\n")[0];
      break;
    }
    refused.set(inSrc, file[2].replace(/\. kite build only compiles.*/, ""));
    rmSync(file[1]);
  }
  const row = { tag, configRefused, refused, differ: new Map(), errors };
  if (configRefused) return row;
  // Compare what kite wrote with tsc's output for the same files.
  const compared = join(base, "tsc-compared");
  if (existsSync(join(base, "tsc", "dist"))) cpSync(join(base, "tsc", "dist"), compared, { recursive: true });
  else mkdirSync(compared);
  for (const file of refused.keys()) rmSync(join(compared, outputName(file)), { force: true });
  const diffed = await run(process.execPath, [join(here, "ast-diff.mjs"), compared, join(base, "kite", "dist")], parser);
  let current = null;
  for (const line of diffed.out.split("\n")) {
    const named = line.match(/^- (.*)$/);
    if (named) current = named[1];
    else if (current && line.trim()) {
      row.differ.set(current, line.trim());
      current = null;
    }
  }
  if (diffed.status !== 0 && row.differ.size === 0) row.differ.set("(ast-diff)", diffed.out.trim());
  return row;
}

const settings = modules.flatMap((module) => targets.map((target) => [module, target]));
const rows = [];
let next = 0;
await Promise.all(
  Array.from({ length: Math.min(jobs, settings.length) }, async () => {
    while (next < settings.length) {
      const [module, target] = settings[next++];
      const row = await setting(module, target);
      rows.push(row);
      const state = row.configRefused
        ? `refused by kite: ${row.configRefused.replace(/^kite: \S+: /, "").slice(0, 100)}`
        : `${files.length - row.refused.size - row.differ.size} same, ${row.refused.size} refused, ${row.differ.size} differ`;
      console.log(`module ${module}, target ${target}: ${state}`);
    }
  }),
);

const compared = rows.filter((row) => !row.configRefused);
const mismatches = rows.flatMap((row) =>
  [...row.differ].map(([file, why]) => {
    const source = files.find((f) => outputName(f) === file);
    const tscErrors = source && row.errors[source] ? `  (tsc reported ${[...row.errors[source]].join(", ")})` : "";
    return `${row.tag} ${file}: ${why}${tscErrors}`;
  }),
);
console.log(`\n${rows.length} settings, ${compared.length} built by kite, ${mismatches.length} mismatches`);
for (const line of mismatches) console.log(`  ${line}`);
// A kite that refused everything would pass vacuously.
if (compared.length === 0) {
  console.log("kite built none of the settings");
  process.exit(1);
}
process.exit(mismatches.length ? 1 : 0);
