// Shared fixtures, server lifecycle, and browser helpers for Shuku Chromium E2E suites.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { deflateSync } from 'node:zlib';

export const mobile = { viewport: { width: 390, height: 844 }, hasTouch: true };

const MAX_STDERR_LINES = 200;
const MAX_STDERR_BYTES = 64 * 1024;
const STARTUP_TIMEOUT_MS = 30_000;
const STOP_TIMEOUT_MS = 5_000;

export function getEnvConfig() {
	const playwrightPath = process.env.SHUKU_PLAYWRIGHT || process.argv[2];
	const upscaleCpu = process.env.SHUKU_UPSCALE_CPU || process.argv[3];
	const upscaleModels = process.env.SHUKU_UPSCALE_MODELS || process.argv[4];
	assert.ok(playwrightPath, 'SHUKU_PLAYWRIGHT (or argv[2]) is required');
	return { playwrightPath, upscaleCpu, upscaleModels };
}

export async function loadChromium() {
	const { playwrightPath } = getEnvConfig();
	const { chromium } = await import(playwrightPath);
	return chromium;
}

// node:test executes t.after hooks in FIFO order; wrap them in a per-test LIFO stack
// so pages/contexts close before servers stop, and servers stop before temp dirs are removed.
const cleanups = new WeakMap();

export function onCleanup(t, fn) {
	let stack = cleanups.get(t);
	if (!stack) {
		stack = [];
		cleanups.set(t, stack);
		t.after(async () => {
			const errors = [];
			for (let i = stack.length - 1; i >= 0; i--) {
				try {
					await stack[i]();
				} catch (err) {
					errors.push(err);
				}
			}
			if (errors.length === 1) throw errors[0];
			if (errors.length > 1) throw new AggregateError(errors, 'Multiple E2E cleanup failures');
		});
	}
	stack.push(fn);
}

export async function makeTempDir(t, prefix = 'shuku-e2e-') {
	const dir = await mkdtemp(join(tmpdir(), prefix));
	onCleanup(t, () => rm(dir, { recursive: true, force: true }));
	return dir;
}

// --- Pure-Node deterministic PNG and uncompressed CBZ (ZIP) builders ---

const CRC_TABLE = new Uint32Array(256);
for (let n = 0; n < 256; n++) {
	let c = n;
	for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
	CRC_TABLE[n] = c >>> 0;
}

function crc32(buf) {
	let c = 0xffffffff;
	for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
	return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
	const typeBuf = Buffer.from(type, 'ascii');
	const len = Buffer.alloc(4);
	len.writeUInt32BE(data.length, 0);
	const crcInput = Buffer.concat([typeBuf, data]);
	const crcBuf = Buffer.alloc(4);
	crcBuf.writeUInt32BE(crc32(crcInput), 0);
	return Buffer.concat([len, crcInput, crcBuf]);
}

const PNG_SIG = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

/**
 * Generates a valid 8-bit RGB PNG Buffer in pure Node (no headless canvas roundtrip).
 * @param {number} width
 * @param {number} height
 * @param {{ bg?: [number, number, number], rect?: { x: number, y: number, w: number, h: number, color: [number, number, number] } }} [opts]
 */
export function makePng(width, height, opts = {}) {
	const [br, bg, bb] = opts.bg ?? [240, 240, 240];
	const stride = 1 + width * 3;
	const raw = Buffer.alloc(stride * height);
	const rect = opts.rect;
	for (let y = 0; y < height; y++) {
		const row = y * stride;
		raw[row] = 0; // filter: None
		for (let x = 0; x < width; x++) {
			const off = row + 1 + x * 3;
			if (
				rect &&
				x >= rect.x &&
				x < rect.x + rect.w &&
				y >= rect.y &&
				y < rect.y + rect.h
			) {
				raw[off] = rect.color[0];
				raw[off + 1] = rect.color[1];
				raw[off + 2] = rect.color[2];
			} else {
				raw[off] = br;
				raw[off + 1] = bg;
				raw[off + 2] = bb;
			}
		}
	}
	const ihdr = Buffer.alloc(13);
	ihdr.writeUInt32BE(width, 0);
	ihdr.writeUInt32BE(height, 4);
	ihdr[8] = 8; // bit depth
	ihdr[9] = 2; // color type: RGB
	ihdr[10] = 0;
	ihdr[11] = 0;
	ihdr[12] = 0;
	return Buffer.concat([
		PNG_SIG,
		pngChunk('IHDR', ihdr),
		pngChunk('IDAT', deflateSync(raw)),
		pngChunk('IEND', Buffer.alloc(0))
	]);
}

/**
 * Builds an uncompressed (STORE) ZIP/CBZ archive Buffer from `{ name, data }` entries.
 * @param {Array<{ name: string, data: Buffer }>} entries
 */
export function makeCbz(entries) {
	const localParts = [];
	const centralParts = [];
	let offset = 0;
	for (const { name, data } of entries) {
		const nameBuf = Buffer.from(name, 'utf8');
		const crc = crc32(data);
		const local = Buffer.alloc(30);
		local.writeUInt32LE(0x04034b50, 0);
		local.writeUInt16LE(20, 4);
		local.writeUInt16LE(0, 6);
		local.writeUInt16LE(0, 8); // STORE
		local.writeUInt16LE(0, 10);
		local.writeUInt16LE(0, 12);
		local.writeUInt32LE(crc, 14);
		local.writeUInt32LE(data.length, 18);
		local.writeUInt32LE(data.length, 22);
		local.writeUInt16LE(nameBuf.length, 26);
		local.writeUInt16LE(0, 28);
		localParts.push(local, nameBuf, data);

		const central = Buffer.alloc(46);
		central.writeUInt32LE(0x02014b50, 0);
		central.writeUInt16LE(20, 4);
		central.writeUInt16LE(20, 6);
		central.writeUInt16LE(0, 8);
		central.writeUInt16LE(0, 10); // STORE
		central.writeUInt16LE(0, 12);
		central.writeUInt16LE(0, 14);
		central.writeUInt32LE(crc, 16);
		central.writeUInt32LE(data.length, 20);
		central.writeUInt32LE(data.length, 24);
		central.writeUInt16LE(nameBuf.length, 28);
		central.writeUInt16LE(0, 30);
		central.writeUInt16LE(0, 32);
		central.writeUInt16LE(0, 34);
		central.writeUInt16LE(0, 36);
		central.writeUInt32LE(0, 38);
		central.writeUInt32LE(offset, 42);
		centralParts.push(central, nameBuf);

		offset += local.length + nameBuf.length + data.length;
	}
	const centralDir = Buffer.concat(centralParts);
	const eocd = Buffer.alloc(22);
	eocd.writeUInt32LE(0x06054b50, 0);
	eocd.writeUInt16LE(0, 4);
	eocd.writeUInt16LE(0, 6);
	eocd.writeUInt16LE(entries.length, 8);
	eocd.writeUInt16LE(entries.length, 10);
	eocd.writeUInt32LE(centralDir.length, 12);
	eocd.writeUInt32LE(offset, 16);
	eocd.writeUInt16LE(0, 20);
	return Buffer.concat([...localParts, centralDir, eocd]);
}

export async function writeBook(booksRoot, rel, pages) {
	const dir = join(booksRoot, rel);
	await mkdir(dir, { recursive: true });
	for (let i = 0; i < pages.length; i++) {
		const name = `${String(i).padStart(2, '0')}.png`;
		await writeFile(join(dir, name), pages[i]);
	}
}

export async function writeRepeatedBook(booksRoot, rel, png, count) {
	const dir = join(booksRoot, rel);
	await mkdir(dir, { recursive: true });
	for (let i = 0; i < count; i++) {
		await writeFile(join(dir, `${String(i).padStart(2, '0')}.png`), png);
	}
}

// --- Server process management ---

export function runShuku(args) {
	try {
		return execFileSync('shuku', args, {
			stdio: ['ignore', 'pipe', 'pipe'],
			encoding: 'utf8'
		});
	} catch (err) {
		throw new Error(`shuku ${args.join(' ')} failed: ${err.stderr || err.message}`);
	}
}

export function apiClient(origin, defaultHeaders = {}) {
	return async (path, init = {}) => {
		const headers = { ...defaultHeaders, ...(init.headers ?? {}) };
		const response = await fetch(origin + path, { ...init, headers });
		if (!response.ok) {
			const body = await response.text().catch(() => '');
			assert.fail(`${path}: ${response.status} ${body}`);
		}
		return response.status === 204 ? null : response.json();
	};
}

/**
 * Runs `shuku scan` (unless `scan: false`) and starts `shuku` on `127.0.0.1:0`.
 * Continuously drains `stderr` into a bounded ring buffer to prevent 64 KiB pipe deadlocks,
 * dumps buffered logs on startup failure or unexpected crash, and awaits child exit with
 * `SIGKILL` fallback during cleanup.
 */
export async function startLibrary(t, args, { scan = true } = {}) {
	if (scan) runShuku([...args, 'scan']);

	const server = spawn('shuku', [...args, '--listen', '127.0.0.1:0'], {
		stdio: ['ignore', 'ignore', 'pipe']
	});

	const stderrLines = [];
	let stderrBytes = 0;
	const pushLine = (line) => {
		stderrLines.push(line);
		stderrBytes += Buffer.byteLength(line) + 1;
		while (stderrLines.length > MAX_STDERR_LINES || stderrBytes > MAX_STDERR_BYTES) {
			const removed = stderrLines.shift();
			stderrBytes -= Buffer.byteLength(removed) + 1;
		}
	};
	const formatStderr = () =>
		stderrLines.length ? `\n--- shuku stderr ---\n${stderrLines.join('\n')}\n--------------------` : '';

	let stopping = false;
	let closed = false;
	const closePromise = new Promise((resolve) => {
		server.once('close', (code, signal) => {
			closed = true;
			resolve({ code, signal });
		});
	});

	const stop = async () => {
		stopping = true;
		if (closed || server.exitCode !== null || server.signalCode !== null) {
			await closePromise;
			return;
		}
		server.kill('SIGINT');
		let killTimer;
		const outcome = await Promise.race([
			closePromise,
			new Promise((resolve) => {
				killTimer = setTimeout(() => resolve('timeout'), STOP_TIMEOUT_MS);
			})
		]);
		clearTimeout(killTimer);
		if (outcome === 'timeout' && !closed) {
			server.kill('SIGKILL');
			await closePromise;
		}
	};
	onCleanup(t, stop);

	const rl = createInterface({ input: server.stderr });

	const origin = await new Promise((resolve, reject) => {
		let settled = false;
		const finish = (fn, value) => {
			if (settled) return;
			settled = true;
			clearTimeout(timer);
			fn(value);
		};

		const timer = setTimeout(() => {
			finish(reject, new Error(`shuku startup timed out after ${STARTUP_TIMEOUT_MS}ms${formatStderr()}`));
		}, STARTUP_TIMEOUT_MS);

		rl.on('line', (line) => {
			pushLine(line);
			if (!settled) {
				const match = line.match(/listen=(127\.0\.0\.1:\d+)/);
				if (match) finish(resolve, 'http://' + match[1]);
			}
		});

		server.once('error', (err) => {
			finish(reject, new Error(`shuku spawn error: ${err.message}${formatStderr()}`));
		});

		closePromise.then(({ code, signal }) => {
			rl.close();
			if (!settled) {
				finish(
					reject,
					new Error(`shuku exited before listening (code=${code}, signal=${signal})${formatStderr()}`)
				);
			} else if (!stopping && code !== 0) {
				console.error(`shuku exited unexpectedly (code=${code}, signal=${signal})${formatStderr()}`);
			}
		});
	});

	return {
		origin,
		api: apiClient(origin),
		logs: () => stderrLines.join('\n'),
		stop
	};
}

// --- Playwright context / page lifecycle with automatic pageerror assertions ---

function trackPageErrors(t, target, label) {
	const errors = [];
	const watch = (page) => {
		page.on('pageerror', (err) => {
			errors.push(err?.stack || String(err));
		});
	};
	if (typeof target.pages === 'function') {
		for (const page of target.pages()) watch(page);
		target.on('page', watch);
	} else {
		watch(target);
	}
	onCleanup(t, () => {
		assert.deepEqual(errors, [], `unexpected uncaught pageerror in ${label}`);
	});
	return errors;
}

export async function openContext(t, browser, options = {}) {
	const context = await browser.newContext(options);
	// Register assertion first so LIFO cleanup closes the context before checking errors.
	trackPageErrors(t, context, 'browser context');
	onCleanup(t, () => context.close());
	return context;
}

export async function openPage(t, browser, options = {}) {
	const page = await browser.newPage(options);
	trackPageErrors(t, page, 'page');
	onCleanup(t, () => page.close());
	return page;
}

// --- Shared UI / network synchronization helpers ---

export function waitCounter(page, expected) {
	return page.waitForFunction(
		(want) => document.querySelector('.top .counter')?.textContent?.trim() === want,
		expected
	);
}

export function resolveCssColor(page, varName) {
	return page.evaluate((name) => {
		const val = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
		const probe = document.createElement('span');
		probe.style.color = val;
		document.body.append(probe);
		const color = getComputedStyle(probe).color;
		probe.remove();
		return color;
	}, varName);
}

export function makeGate(t) {
	let resolveFn = null;
	let promise = Promise.resolve();
	const hold = () => {
		promise = new Promise((resolve) => {
			resolveFn = resolve;
		});
	};
	const release = () => {
		const fn = resolveFn;
		resolveFn = null;
		promise = Promise.resolve();
		fn?.();
	};
	onCleanup(t, release);
	return { hold, release, wait: () => promise };
}

export function makeTracker(timeoutMs = 15_000) {
	const waiters = [];
	const notify = () => {
		for (let i = waiters.length - 1; i >= 0; i--) {
			if (waiters[i].check()) {
				const { resolve, timer } = waiters.splice(i, 1)[0];
				clearTimeout(timer);
				resolve();
			}
		}
	};
	const waitUntil = (check, label) => {
		if (check()) return Promise.resolve();
		return new Promise((resolve, reject) => {
			const waiter = {
				check,
				resolve,
				timer: setTimeout(() => {
					const idx = waiters.indexOf(waiter);
					if (idx >= 0) waiters.splice(idx, 1);
					reject(new Error(`等待超时: ${label}`));
				}, timeoutMs)
			};
			waiters.push(waiter);
		});
	};
	return { notify, waitUntil };
}
