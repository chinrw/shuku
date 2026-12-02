import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ProgressReporter } from './progress';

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
		const first = Promise.withResolvers<void>();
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
		first.resolve();
		await slow;
		reporter.turn(7, 500);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 7, client_time: 500, last_page_time: 300 });
	});

	it('writes a manual change only after earlier page turns finish', async () => {
		const pending = Promise.withResolvers<void>();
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
		pending.resolve();
		await first;
		expect(await done).toBe(false);
		reporter.turn(7, 300);
		await reporter.flush();
		expect(send.mock.lastCall?.[1]).toEqual({ page: 7, client_time: 300 });
	});
});
