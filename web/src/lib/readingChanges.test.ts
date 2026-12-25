import { afterEach, expect, it, vi } from 'vitest';
import { beginLibraryLoad, clearLibraryCache, getLibraryShell, setLibraryShell } from './libraryCache';
import { watchReading } from './readingChanges';

afterEach(() => {
	clearLibraryCache();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

function start() {
	vi.useFakeTimers();
	const doc = Object.assign(new EventTarget(), { hidden: false });
	const net = { onLine: true };
	const win = new EventTarget();
	const requests: { path: string; signal: AbortSignal; resolve: (r: Response) => void; reject: (error: Error) => void }[] = [];
	vi.stubGlobal('document', doc);
	vi.stubGlobal('window', win);
	vi.stubGlobal('navigator', net);
	vi.stubGlobal('fetch', (path: string, { signal }: RequestInit) =>
		new Promise<Response>((resolve, reject) => requests.push({ path, signal: signal!, resolve, reject }))
	);
	const apply = vi.fn(() => true);
	const reload = vi.fn(async () => {});
	const stop = watchReading(10, apply, reload);
	return { requests, apply, reload, doc, net, win, stop };
}

const progress = { page: 7, client_time: 55, finished: false };
const change = () => Response.json({ reading_revision: 11, patch: { id: 7, progress } });

it('renews idle requests and applies a single patch without expiring the library shell', async () => {
	const { requests, apply, reload, stop } = start();
	setLibraryShell(beginLibraryLoad().generation, {
		categories: [], newCount: 3, libraryName: '书库', pinnedTags: [], readingRevision: 10
	});
	requests[0].resolve(new Response(null, { status: 204 }));
	await vi.advanceTimersByTimeAsync(0);
	requests[1].resolve(change());
	await vi.advanceTimersByTimeAsync(0);
	expect(apply).toHaveBeenCalledExactlyOnceWith({ id: 7, progress });
	expect(getLibraryShell('/')?.readingRevision).toBe(11);
	expect(requests.map((r) => r.path)).toEqual([10, 10, 11].map((n) => '/api/reading/changes?since=' + n));
	expect(reload).not.toHaveBeenCalled();
	requests[2].resolve(Response.json({ reading_revision: 14, patch: null }));
	await vi.advanceTimersByTimeAsync(0);
	expect(reload).toHaveBeenCalledOnce();
	expect(requests).toHaveLength(3);
	stop();
});

it('drops late replies when hidden or offline, and catches up once on return', async () => {
	const { requests, apply, reload, doc, net, win, stop } = start();
	doc.hidden = true;
	doc.dispatchEvent(new Event('visibilitychange'));
	expect(requests[0].signal.aborted).toBe(true);
	requests[0].resolve(change());
	await vi.advanceTimersByTimeAsync(30_000);
	expect(requests).toHaveLength(1);
	expect(apply).not.toHaveBeenCalled();
	net.onLine = false;
	doc.hidden = false;
	doc.dispatchEvent(new Event('visibilitychange'));
	requests[1].reject(new TypeError('offline'));
	await vi.advanceTimersByTimeAsync(30_000);
	expect(requests).toHaveLength(2);
	net.onLine = true;
	win.dispatchEvent(new Event('online'));
	doc.dispatchEvent(new Event('visibilitychange'));
	expect(requests).toHaveLength(3);
	expect(requests[2].path).toBe(requests[0].path);
	apply.mockReturnValue(false);
	requests[2].resolve(change());
	await vi.advanceTimersByTimeAsync(0);
	expect(reload).toHaveBeenCalledOnce();
	stop();
	win.dispatchEvent(new Event('online'));
	expect(requests).toHaveLength(3);
});

it('still synchronizes a reachable private library when the browser reports no Internet', async () => {
	const { requests, net, win, apply, stop } = start();
	net.onLine = false;
	win.dispatchEvent(new Event('offline'));
	expect(requests[0].signal.aborted).toBe(true);
	requests[1].resolve(change());
	await vi.advanceTimersByTimeAsync(0);
	expect(apply).toHaveBeenCalledOnce();
	expect(requests[2].path).toBe('/api/reading/changes?since=11');
	stop();
});

it('backs off on errors and cancels all activity on navigation', async () => {
	const { requests, stop } = start();
	requests[0].resolve(Response.json({}, { status: 503 }));
	await vi.advanceTimersByTimeAsync(4999);
	expect(requests).toHaveLength(1);
	await vi.advanceTimersByTimeAsync(1);
	expect(requests).toHaveLength(2);
	stop();
	expect(requests[1].signal.aborted).toBe(true);
	await vi.advanceTimersByTimeAsync(10_000);
	expect(requests).toHaveLength(2);
});

it('clears current controller before reload return so visibilitychange can recover if route stays mounted', async () => {
	const { requests, reload, doc, stop } = start();
	requests[0].resolve(Response.json({ reading_revision: 11, patch: null }));
	await vi.advanceTimersByTimeAsync(0);
	expect(reload).toHaveBeenCalledOnce();
	expect(requests).toHaveLength(1);
	// Tab remains visible; a later visibilitychange event must be able to resume without wedging.
	doc.dispatchEvent(new Event('visibilitychange'));
	expect(requests).toHaveLength(2);
	stop();
});
