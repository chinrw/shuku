import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { forAllAsync, shrinkArray } from './prop.test-util';
import { ProgressReporter, resumePage } from './progress';

describe('ProgressReporter', () => {
	const onError = (error: unknown) => {
		throw error;
	};

	beforeEach(() => vi.useFakeTimers());
	afterEach(() => vi.useRealTimers());

	it('sends only the last page of a burst, stamped with its turn time', async () => {
		const send = vi.fn().mockResolvedValue({ accepted: true });
		const reporter = new ProgressReporter(7, 9, onError, send, 1000);
		reporter.turn(1, 100);
		reporter.turn(2, 200);
		reporter.turn(3, 300);
		expect(send).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(1000);
		expect(send).toHaveBeenCalledExactlyOnceWith(7, { page: 3, client_time: 300 }, { keepalive: false });
	});

	it('flushes immediately with keepalive and does not resend afterwards', async () => {
		const send = vi.fn().mockResolvedValue({ accepted: true });
		const reporter = new ProgressReporter(7, 9, onError, send, 1000);
		reporter.turn(4, 400);
		await reporter.flush(true);
		expect(send).toHaveBeenCalledExactlyOnceWith(7, { page: 4, client_time: 400 }, { keepalive: true });
		await vi.advanceTimersByTimeAsync(1000);
		await reporter.flush(true);
		expect(send).toHaveBeenCalledOnce();
	});

	it('resumes only the pending book and never lets a late reply discard the next turn', async () => {
		const first = Promise.withResolvers<void>();
		const second = Promise.withResolvers<void>();
		const send = vi.fn().mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
		const old = new ProgressReporter(7, 9, onError, send);
		old.turn(1, 100);
		const slow = old.flush(true);
		expect(resumePage(7, null)).toBe(1);
		expect(resumePage(8, null)).toBe(0);
		expect(resumePage(7, { page: 8, client_time: 110, finished: false })).toBe(8);
		const next = new ProgressReporter(7, 9, onError, send);
		next.turn(2, 120);
		const pending = next.flush(true);
		first.resolve();
		await slow;
		expect(resumePage(7, null)).toBe(2);
		second.reject(new Error('offline'));
		await expect(pending).rejects.toThrow('offline');
		expect(resumePage(7, null)).toBe(0);
	});

	it('passes failures of a direct flush to the caller', async () => {
		const send = vi.fn().mockRejectedValue(new Error('offline'));
		const reporter = new ProgressReporter(7, 9, onError, send, 1000);
		reporter.turn(1, 100);
		await expect(reporter.flush()).rejects.toThrow('offline');
	});

	it('reports failures of a timed send through onError', async () => {
		const error = new Error('offline');
		const failing = vi.fn();
		const reporter = new ProgressReporter(7, 9, failing, vi.fn().mockRejectedValue(error), 1000);
		reporter.turn(1, 100);
		await vi.advanceTimersByTimeAsync(1000);
		expect(failing).toHaveBeenCalledExactlyOnceWith(error);
	});

	it('keeps a last-page visit even when leaving it before the timer fires', async () => {
		const send = vi.fn().mockResolvedValue({ accepted: true });
		const reporter = new ProgressReporter(7, 9, onError, send);
		reporter.turn(9, 100);
		reporter.turn(8, 200);
		await reporter.flush(true);
		expect(send).toHaveBeenLastCalledWith(
			7, { page: 8, client_time: 200, last_page_time: 100 }, { keepalive: true }
		);
		reporter.turn(7, 300);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 7, client_time: 300 });
	});

	it('retains an unconfirmed visit across failed and out-of-order requests', async () => {
		const first = Promise.withResolvers<{ accepted: boolean; progress: { page: number; client_time: number; finished: boolean } }>();
		const send = vi.fn()
			.mockReturnValueOnce(first.promise)
			.mockRejectedValueOnce(new Error('offline'))
			.mockResolvedValue({ accepted: true });
		const reporter = new ProgressReporter(7, 9, onError, send);
		reporter.turn(9, 100);
		const slow = reporter.flush();
		reporter.turn(8, 200);
		reporter.turn(9, 300);
		reporter.turn(8, 400);
		await expect(reporter.flush()).rejects.toThrow('offline');
		first.resolve({ accepted: true, progress: { page: 9, client_time: 100, finished: true } });
		await slow;
		reporter.turn(7, 500);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 7, client_time: 500, last_page_time: 300 });
	});

	it('writes a manual change only after earlier page turns finish', async () => {
		const pending = Promise.withResolvers<{ accepted: boolean; progress: { page: number; client_time: number; finished: boolean } }>();
		const send = vi.fn().mockReturnValueOnce(pending.promise).mockResolvedValue({ accepted: true });
		const reporter = new ProgressReporter(7, 9, onError, send);
		reporter.turn(9, 100);
		const first = reporter.flush();
		reporter.turn(8, 200);
		const unmark = vi.fn().mockResolvedValue(false);
		const done = reporter.mark(unmark);
		expect(send.mock.lastCall?.[1]).toEqual({ page: 8, client_time: 200, last_page_time: 100 });
		await Promise.resolve();
		expect(unmark).not.toHaveBeenCalled();
		pending.resolve({ accepted: true, progress: { page: 9, client_time: 100, finished: true } });
		await first;
		expect(await done).toBe(false);
		reporter.turn(7, 300);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 7, client_time: 300 });
	});

	it('WEB-3 & P1#6: strictly increments client_time across clock rollbacks and preserves last_page_time when accepted=false', async () => {
		let serverTime = 0;
		const send = vi.fn(async (_id, progress) => {
			expect(
				progress.last_page_time === undefined || progress.last_page_time <= progress.client_time
			).toBe(true);
			const accepted = progress.client_time > serverTime;
			if (accepted) serverTime = progress.client_time;
			return { accepted, progress: { page: progress.page, client_time: serverTime, finished: false } };
		});
		const reporter = new ProgressReporter(7, 9, onError, send);
		reporter.turn(9, 2000);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 9, client_time: 2000 });

		// 系统时钟回拨 50ms 后翻回前页：client_time 严格递增至 2001 > 2000，被服务端接受。
		reporter.turn(8, 1950);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 8, client_time: 2001 });
		expect(serverTime).toBe(2001);

		// 服务端返回 accepted=false（例如他端时间戳领先）时，不清除待补报的末页记录。
		serverTime = 5000;
		reporter.turn(9, 2100);
		reporter.turn(8, 2050);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 8, client_time: 2101, last_page_time: 2100 });
		// 后续时间追平后被接受，仍须携带未确认的 last_page_time: 2100。
		reporter.turn(7, 6000);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 7, client_time: 6000, last_page_time: 2100 });
		// 接受后清除，下一轮不再携带。
		reporter.turn(6, 6100);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 6, client_time: 6100 });
	});

	it('only an accepted report containing the latest last-page visit clears it, under arbitrary reply order', async () => {
		await forAllAsync(
			'progress-out-of-order',
			(rng) => {
				const reports = rng.array(2, 12, (r) => ({ page: r.pick([8, 9]), accepted: r.bool() }));
				return { reports, replies: rng.shuffle(reports.map((_, index) => index)) };
			},
			async ({ reports, replies }) => {
				const gates = reports.map(() => Promise.withResolvers<{ accepted: boolean }>());
				const send = vi.fn().mockResolvedValue({ accepted: true });
				for (const gate of gates) send.mockReturnValueOnce(gate.promise);
				const reporter = new ProgressReporter(7, 9, onError, send);
				// 先发出全部请求，再把响应按随机顺序交给上报器。
				const inFlight = reports.map(({ page }, index) => {
					reporter.turn(page, 1000 + index);
					return reporter.flush();
				});
				for (const index of replies) {
					gates[index].resolve({ accepted: reports[index].accepted });
					await inFlight[index];
				}
				const lastVisit = reports.findLastIndex(({ page }) => page === 9);
				const pending = lastVisit >= 0 && !reports.slice(lastVisit).some(({ accepted }) => accepted);
				reporter.turn(8, 2000);
				await reporter.flush();
				expect(send.mock.lastCall?.[1].last_page_time).toBe(pending ? 1000 + lastVisit : undefined);
			}
		);
	});

	it('property: arbitrary turn/clock-jump/flush/mark/failure sequences satisfy strict monotonicity and accepted semantics', async () => {
		class OfflineError extends Error {}
		type Step =
			| { kind: 'turn'; page: number; now: number }
			| { kind: 'flush'; fail: boolean; rejectByServer: boolean }
			| { kind: 'mark' };
		await forAllAsync(
			'progress-reporter',
			(rng) =>
				rng.array(1, 20, (r): Step => {
					const roll = r.int(0, 5);
					if (roll <= 2) return { kind: 'turn', page: r.int(0, 9), now: r.int(500, 3000) };
					if (roll <= 4) {
						return { kind: 'flush', fail: r.bool(0.25), rejectByServer: r.bool(0.2) };
					}
					return { kind: 'mark' };
				}),
			async (steps) => {
				const sent: { accepted: boolean; page: number; client_time: number; last_page_time?: number }[] = [];
				let nextFail = false;
				let nextReject = false;
				let serverTime = -Infinity;
				let inflight = 0;
				const send = vi.fn(async (_id, progress) => {
					expect(
						progress.last_page_time === undefined || progress.last_page_time <= progress.client_time
					).toBe(true);
					inflight++;
					await Promise.resolve();
					inflight--;
					if (nextFail) {
						nextFail = false;
						throw new OfflineError('offline');
					}
					const accepted = !nextReject && progress.client_time > serverTime;
					nextReject = false;
					if (accepted) serverTime = progress.client_time;
					sent.push({ accepted, ...progress });
					return {
						accepted,
						progress: { page: progress.page, client_time: Math.max(serverTime, progress.client_time), finished: false }
					};
				});
				const reporter = new ProgressReporter(7, 9, () => {}, send, 1000);
				let lastFlushedTime = -Infinity;
				let unconfirmedLastPage = false;
				for (const step of steps) {
					if (step.kind === 'turn') {
						reporter.turn(step.page, step.now);
						if (step.page === 9) unconfirmedLastPage = true;
					} else if (step.kind === 'flush') {
						nextFail = step.fail;
						nextReject = step.rejectByServer;
						const before = sent.length;
						let failedOffline = false;
						try {
							await reporter.flush();
						} catch (err) {
							if (err instanceof OfflineError) failedOffline = true;
							else throw err;
						}
						if (!failedOffline && sent.length > before) {
							const last = sent.at(-1)!;
							// 严格递增（匹配 store.rs:635 的 client_time > existing）。
							expect(last.client_time).toBeGreaterThan(lastFlushedTime);
							lastFlushedTime = last.client_time;
							if (unconfirmedLastPage) {
								expect(last.page === 9 || last.last_page_time !== undefined).toBe(true);
								if (last.accepted) unconfirmedLastPage = false;
							}
						}
					} else {
						nextFail = false;
						nextReject = false;
						await reporter.mark(async () => {
							expect(inflight).toBe(0);
							return true;
						});
						unconfirmedLastPage = false;
					}
				}
			},
			{ runs: 80, shrink: shrinkArray }
		);
	});
});
