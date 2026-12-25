import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Status } from './admin';

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

const makeStatus = (archives: number): Status => ({
	server: {
		version: '0.2.1',
		started_at: 1000,
		content_dir: '/lib',
		data_dir: '/data',
		web_dir: '/web',
		listen: '127.0.0.1:3002'
	},
	library: {
		archives,
		pages: archives * 10,
		bytes: 1024,
		hashed: archives,
		lrr_imported: 0,
		lrr_pending: 0,
		with_progress: 0,
		read_last_week: 0,
		categories: 0,
		tankoubons: 0,
		tags: 0,
		namespaces: 0
	},
	storage: {
		database_bytes: 100,
		wal_bytes: 0,
		cache_bytes: 0,
		cache_files: 0,
		upscale_cache_bytes: 0,
		upscale_cache_files: 0
	},
	snapshot: { built_at: 1000, archives, read_ms: 1, build_ms: 1 },
	scan: {
		running: false,
		started_at: null,
		finished_at: null,
		total: 0,
		processed: 0,
		error: null,
		report: { added: 0, updated: 0, moved: 0, unchanged: 0, skipped: 0, failed: 0 },
		issues: { failed: 0, unreadable: 0, missing: 0, broken: 0 }
	},
	hash: {
		running: false,
		started_at: null,
		finished_at: null,
		total: 0,
		error: null,
		report: { hashed: 0, skipped: 0, failed: 0 }
	}
});

describe('AdminStatus poller', () => {
	it('drops out-of-order stale responses and pauses polling while document.hidden', async () => {
		vi.resetModules();
		vi.useFakeTimers();
		const doc = Object.assign(new EventTarget(), { hidden: false });
		vi.stubGlobal('document', doc);

		const gates: PromiseWithResolvers<Response>[] = [];
		const mockFetch = vi.fn(() => {
			const gate = Promise.withResolvers<Response>();
			gates.push(gate);
			return gate.promise;
		});
		vi.stubGlobal('fetch', mockFetch);

		const { adminStatus } = await import('./adminStatus.svelte');
		const stop = adminStatus.poll();
		expect(mockFetch).toHaveBeenCalledTimes(1);

		// Timer tick while first request is still in flight does not pile up overlapping polls.
		await vi.advanceTimersByTimeAsync(5000);
		expect(mockFetch).toHaveBeenCalledTimes(1);

		// Explicit manual refresh supersedes the slow first request; late response #1 is ignored.
		const manual = adminStatus.refresh(true);
		expect(mockFetch).toHaveBeenCalledTimes(2);
		gates[1].resolve(Response.json(makeStatus(99)));
		await manual;
		expect(adminStatus.current?.library.archives).toBe(99);

		gates[0].resolve(Response.json(makeStatus(1)));
		await Promise.resolve();
		await Promise.resolve();
		expect(adminStatus.current?.library.archives).toBe(99);

		// Hidden tab skips timer ticks; returning to foreground triggers catch-up refresh.
		doc.hidden = true;
		await vi.advanceTimersByTimeAsync(15_000);
		expect(mockFetch).toHaveBeenCalledTimes(2);

		doc.hidden = false;
		doc.dispatchEvent(new Event('visibilitychange'));
		expect(mockFetch).toHaveBeenCalledTimes(3);
		gates[2].resolve(Response.json(makeStatus(120)));
		await vi.advanceTimersByTimeAsync(0);
		expect(adminStatus.current?.library.archives).toBe(120);

		stop();
		await vi.advanceTimersByTimeAsync(15_000);
		expect(mockFetch).toHaveBeenCalledTimes(3);
	});
});
