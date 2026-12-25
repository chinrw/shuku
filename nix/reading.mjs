// Entry point running all split Chromium E2E test suites under nix/e2e/.
import { spawnSync } from 'node:child_process';
import { readdirSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const e2eDir = join(here, 'e2e');
const suites = readdirSync(e2eDir)
	.filter((name) => name.endsWith('.test.mjs'))
	.sort()
	.map((name) => join(e2eDir, name));

if (suites.length === 0) {
	console.error(`No E2E test suites found in ${e2eDir}`);
	process.exit(1);
}

const env = { ...process.env };
if (process.argv[2]) env.SHUKU_PLAYWRIGHT = process.argv[2];
if (process.argv[3]) env.SHUKU_UPSCALE_CPU = process.argv[3];
if (process.argv[4]) env.SHUKU_UPSCALE_MODELS = process.argv[4];

// Cap parallel Chromium+upscaler test files to avoid CPU/RAM thrashing on small CI runners.
const concurrency = Number(env.SHUKU_E2E_CONCURRENCY) || Math.min(3, Math.max(1, availableParallelism() - 1));
const result = spawnSync(
	process.execPath,
	['--test', `--test-concurrency=${concurrency}`, '--test-reporter=spec', ...suites],
	{ env, stdio: 'inherit' }
);

if (result.error) {
	console.error(result.error);
	process.exit(1);
}
process.exit(result.status ?? 1);
