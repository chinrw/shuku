import { afterEach, describe, expect, it, vi } from 'vitest';
import { forAll, forAllAsync } from './prop.test-util';
import {
	effectiveProgress,
	forgetFinished,
	markFinished,
	noteFinished,
	rememberProgress,
	settleFinished
} from './finished.svelte';
import { nextVolume } from './series';
import type { ArchiveItem, Progress } from './api';

const done = { page: 9, client_time: 1, finished: true };
const finishedOf = (id: number, progress: Progress | null) =>
	effectiveProgress(id, progress, 10)?.finished ?? false;

afterEach(() => {
	forgetFinished();
	vi.unstubAllGlobals();
});

describe('finished overrides', () => {
	it('uses the server page and timestamp before a new volume enters the reading snapshot', async () => {
		vi.stubGlobal('fetch', vi.fn().mockResolvedValue(Response.json({ progress: done })));
		await markFinished(1, true);
		const first = { id: 1, page_count: 10, progress: effectiveProgress(1, null, 10) };
		const second = { id: 2, page_count: 10, progress: null };
		expect(first.progress).toEqual(done);
		expect(nextVolume([first, second] as ArchiveItem[])?.id).toBe(2);
		const reread = { ...done, page: 3, client_time: 2 };
		expect(effectiveProgress(1, reread, 10)).toBe(reread);
	});

	it('does not let a delayed unmark overwrite a newer last-page report', async () => {
		const reply = Promise.withResolvers<Response>();
		vi.stubGlobal('fetch', vi.fn(() => reply.promise));
		const pending = markFinished(1, false);
		rememberProgress(1, done);
		reply.resolve(Response.json({ progress: { ...done, page: 7, client_time: 0, finished: false } }));
		await pending;
		expect(effectiveProgress(1, null, 10)).toBe(done);
	});

	it('keeps the confirmed page for batch changes and never invents a page for an empty archive', () => {
		const started = { ...done, page: 3, finished: false };
		rememberProgress(1, started);
		noteFinished([1, 2, 3, 4], true);
		expect(effectiveProgress(1, null, 10)).toEqual({ ...started, finished: true });
		expect(effectiveProgress(2, started, 10)).toEqual({ ...started, finished: true });
		expect(effectiveProgress(3, null, 10)).toMatchObject({ page: 9, finished: true });
		expect(effectiveProgress(4, null, 0)).toBeNull();
		noteFinished([3], false);
		expect(effectiveProgress(3, null, 10)).toMatchObject({ page: 9, finished: false });
	});

	it('property: a shorter archive never displays a stale page outside the new list', () => {
		forAll('shorter-archive', (rng) => rng.int(0, 100), (count) => {
			const latest = count ? { page: count - 1, client_time: 1, finished: false } : null;
			rememberProgress(42, { page: count + 1, client_time: 2, finished: true });
			expect(effectiveProgress(42, latest, count)).toBe(latest);
		});
	});

	it('shows a fresh change until the snapshot has caught up', () => {
		forgetFinished();
		noteFinished([1], false);
		expect(finishedOf(1, done)).toBe(false);
		settleFinished(Date.now() + 1_000);
		expect(finishedOf(1, done)).toBe(false);
		settleFinished(Date.now() + 12_000);
		expect(finishedOf(1, done)).toBe(true);
	});

	it('a fresh committed list supersedes an earlier mark even when the page time is unchanged', () => {
		const before = Date.now() - 1;
		rememberProgress(1, done);
		settleFinished(before, true);
		expect(finishedOf(1, null)).toBe(true);
		settleFinished(Date.now() + 1, true);
		expect(finishedOf(1, { ...done, finished: false })).toBe(false);
	});

	it('drops everything after a batch over search results', () => {
		noteFinished([2], true);
		forgetFinished();
		expect(finishedOf(2, null)).toBe(false);
	});

	it('WEB-6a: serializes per-archive markFinished calls while running different archives concurrently', async () => {
		const first = Promise.withResolvers<Response>();
		const other = Promise.withResolvers<Response>();
		const calls: { url: string; finished: boolean }[] = [];
		vi.stubGlobal(
			'fetch',
			vi.fn((url: string, init?: RequestInit) => {
				const body = JSON.parse(String(init?.body));
				calls.push({ url, finished: body.finished });
				if (url.endsWith('/42/finished') && body.finished) return first.promise;
				if (url.endsWith('/99/finished')) return other.promise;
				return Promise.resolve(
					Response.json({ progress: { page: 5, client_time: 100, finished: body.finished } })
				);
			})
		);

		const p1 = markFinished(42, true);
		const p2 = markFinished(42, false);
		const pOther = markFinished(99, true);
		// 同一本书的第二次请求必须排队等待第一次结束，另一本书 99 立即发出不被阻塞。
		await Promise.resolve();
		expect(calls).toEqual([
			{ url: '/api/archives/42/finished', finished: true },
			{ url: '/api/archives/99/finished', finished: true }
		]);

		other.resolve(Response.json({ progress: { page: 1, client_time: 10, finished: true } }));
		await pOther;
		expect(finishedOf(99, null)).toBe(true);

		first.resolve(Response.json({ progress: { page: 5, client_time: 100, finished: true } }));
		await Promise.all([p1, p2]);
		expect(calls.at(-1)).toEqual({ url: '/api/archives/42/finished', finished: false });
		expect(finishedOf(42, done)).toBe(false);
	});

	it('WEB-6a: ignores stale in-flight response superseded by noteFinished or forgetFinished', async () => {
		const inflight = Promise.withResolvers<Response>();
		vi.stubGlobal('fetch', vi.fn(() => inflight.promise));
		const task = markFinished(42, true);
		await Promise.resolve();
		noteFinished([42], false);
		inflight.resolve(Response.json({ progress: { page: 5, client_time: 100, finished: true } }));
		await task;
		expect(finishedOf(42, done)).toBe(false);
	});

	it('property: rapid markFinished sequences per archive always converge to the final intended state', async () => {
		await forAllAsync(
			'finished-serialization',
			(rng) =>
				rng.array(1, 14, (r) => ({
					id: r.pick([1, 2, 3]),
					finished: r.bool(),
					fail: r.bool(0.2)
				})),
			async (ops) => {
				forgetFinished();
				let idx = 0;
				const expected = new Map<number, boolean>();
				vi.stubGlobal(
					'fetch',
					vi.fn(async (_url: string, init?: RequestInit) => {
						const body = JSON.parse(String(init?.body));
						const fail = ops[idx++]?.fail ?? false;
						await Promise.resolve();
						if (fail) return Response.json({ error: 'boom' }, { status: 500 });
						return Response.json({ progress: { page: 0, client_time: 1, finished: body.finished } });
					})
				);
				const tasks = ops.map((op) =>
					markFinished(op.id, op.finished).then(
						() => {
							expected.set(op.id, op.finished);
						},
						() => {}
					)
				);
				await Promise.all(tasks);
				for (const [id, want] of expected) {
					expect(finishedOf(id, null)).toBe(want);
				}
			},
			{ runs: 50 }
		);
	});
});
