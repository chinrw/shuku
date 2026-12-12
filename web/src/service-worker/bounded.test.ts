import { describe, expect, it } from 'vitest';
import { forAllAsync, shrinkArray } from '../lib/prop.test-util';
import { BoundedCache } from './bounded';

/** 只实现 BoundedCache 用到的部分，按存入顺序保存，和 Cache Storage 一样。 */
class FakeCache {
	entries = new Map<string, Response>();
	requests = new Map<string, Request>();
	keysCalls = 0;
	matchCalls = 0;
	peakBytes = 0;
	/** 模拟底层配额收紧：不为 null 时超出该上限的 put 会抛 QuotaExceededError。 */
	hardCap: number | null = null;

	totalBytes(): number {
		let sum = 0;
		for (const res of this.entries.values()) sum += Number(res.headers.get('content-length')) || 0;
		return sum;
	}

	async put(key: string | Request, response: Response) {
		const request = typeof key === 'string' ? new Request(key) : key;
		const url = request.url;
		const incoming = Number(response.headers.get('content-length')) || 0;
		const existing = Number(this.entries.get(url)?.headers.get('content-length')) || 0;
		const projected = this.totalBytes() - existing + incoming;
		if (this.hardCap !== null && projected > this.hardCap) {
			throw new DOMException('Quota exceeded', 'QuotaExceededError');
		}
		this.entries.delete(url);
		this.entries.set(url, response);
		this.requests.set(url, request);
		this.peakBytes = Math.max(this.peakBytes, this.totalBytes());
	}
	async match(key: string | Request) {
		this.matchCalls++;
		return this.entries.get(typeof key === 'string' ? key : key.url)?.clone();
	}
	async keys() {
		this.keysCalls++;
		return [...this.entries.keys()].map((url) => this.requests.get(url)!);
	}
	async delete(key: Request | string) {
		const url = typeof key === 'string' ? key : key.url;
		this.requests.delete(url);
		return this.entries.delete(url);
	}
}

const image = (size: number, sized = true) =>
	new Response(new Uint8Array(size), {
		headers: sized ? { 'content-length': String(size) } : {}
	});
const url = (n: number) => `https://shuku.test/api/archives/1/pages/${n}?v=h`;

function setup(budget: number) {
	let fake = new FakeCache();
	const storage = {
		open: async () => fake as unknown as Cache,
		delete: async () => {
			fake = new FakeCache();
			return true;
		}
	};
	const restart = (limit = budget) => new BoundedCache('pages', async () => limit, storage);
	return { fake: () => fake, cache: restart(), restart };
}

describe('BoundedCache', () => {
	it('evicts the oldest entries once the budget is exceeded, down to 90%', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		for (let n = 0; n < 5; n++) await cache.put(url(n), image(20));
		expect(fake.entries.size).toBe(5);
		await cache.put(url(5), image(20));
		// 120 > 100，删到 90 以下：去掉最早的两条。
		expect([...fake.entries.keys()]).toEqual([url(2), url(3), url(4), url(5)]);
	});

	it('moves a re-stored URL to the end so it is evicted last', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		for (let n = 0; n < 5; n++) await cache.put(url(n), image(20));
		await cache.put(url(0), image(20));
		await cache.put(url(5), image(20));
		expect([...fake.entries.keys()]).toEqual([url(3), url(4), url(0), url(5)]);
	});

	it('skips a single response larger than a quarter of the budget', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		await cache.put(url(0), image(26));
		expect(fake.entries.size).toBe(0);
	});

	it('measures responses without Content-Length and records the size', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		await cache.put(url(0), image(10, false));
		const stored = await fake.match(url(0));
		expect(stored?.headers.get('content-length')).toBe('10');
		expect((await stored!.arrayBuffer()).byteLength).toBe(10);
	});

	it('keeps the count right when the same URL is replaced concurrently', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		for (let n = 0; n < 5; n++) await cache.put(url(n), image(20));
		await Promise.all([cache.put(url(0), image(1)), cache.put(url(0), image(1))]);
		// 实际 81，再存 20 超出上限，删掉最早的一条。两次替换都按 20 扣减的话计数是 62，不会淘汰。
		await cache.put(url(5), image(20));
		expect([...fake.entries.keys()]).toEqual([url(2), url(3), url(4), url(0), url(5)]);
	});

	it('drops writes that were not current when their turn came', async () => {
		const { fake, cache } = setup(100);
		await cache.put(url(0), image(10), () => false);
		expect(fake().entries.size).toBe(0);
	});

	it('clears after pending writes and starts counting afresh', async () => {
		const { fake, cache } = setup(100);
		for (let n = 0; n < 4; n++) await cache.put(url(n), image(20));
		// 退出登录前发出的写入：清掉时它已经不算数了。
		let current = true;
		const pending = cache.put(url(4), image(20), () => current);
		current = false;
		await cache.clear();
		await pending;
		expect(fake().entries.size).toBe(0);
		// 清掉前计数是 100；清掉后从 0 数起，再存 5 条不该淘汰。
		for (let n = 0; n < 5; n++) await cache.put(url(n), image(20));
		expect(fake().entries.size).toBe(5);
	});

	it('counts entries stored before the worker restarted', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		for (let n = 0; n < 4; n++) await fake.put(url(n), image(20));
		await cache.put(url(4), image(20));
		expect(fake.entries.size).toBe(5);
		await cache.put(url(5), image(20));
		expect(fake.entries.size).toBe(4);
	});

	it('rebuilds byte counts from cache keys, falling back for legacy entries and colliding Vary', async () => {
		const { fake, cache, restart } = setup(100);
		const compressed = image(20);
		compressed.headers.set('content-encoding', 'gzip');
		compressed.headers.set('content-length', '4');
		await cache.put(url(0), compressed);
		await cache.put(url(1), image(20, false));
		const variant = image(20);
		variant.headers.set('vary', 'Accept-Encoding, X-Shuku-Cache-Bytes');
		await cache.put(url(2), variant);
		await fake().put(url(3), image(20));
		expect(fake().requests.get(url(2))!.headers.has('x-shuku-cache-bytes')).toBe(false);
		const cold = restart();
		await cold.put(url(4), image(20));
		expect(fake().matchCalls).toBe(2);
		await cold.put(url(5), image(20));
		expect([...fake().entries.keys()]).toEqual([url(2), url(3), url(4), url(5)]);
		// 即便新响应不再带 Vary，替换时仍须匹配旧响应。
		await cold.put(url(2), image(5));
		expect(fake().requests.get(url(2))!.headers.has('x-shuku-cache-bytes')).toBe(false);
		const uncacheable = image(2);
		uncacheable.headers.set('vary', '*');
		await cold.put(url(2), uncacheable);
		expect(await cold.match(url(2))).toBeUndefined();
	});

	it('enforces a smaller post-restart budget on existing entries, including the single-entry cap', async () => {
		const { fake, cache, restart } = setup(100);
		for (let n = 0; n < 3; n++) await cache.put(url(n), image(20));
		await cache.put(url(3), image(8));
		await restart(40).put(url(4), image(5));
		expect([...fake().entries.keys()]).toEqual([url(3), url(4)]);
		await restart(0).put(url(5), image(1));
		expect(fake().entries.size).toBe(0);
	});

	it('only makes necessary room before put succeeds, not the extra 10% trim', async () => {
		const { fake, cache } = setup(100);
		for (let i = 0; i < 10; i++) await cache.put(url(i), image(10));
		fake().put = async () => { throw new Error('disk error'); };
		await expect(cache.put(url(10), image(8))).rejects.toThrow('disk error');
		expect(fake().totalBytes()).toBe(90);
	});

	it('property: pre-trim and failed quota retries share one cap; successful trim retains FIFO', async () => {
		await forAllAsync(
			'full-cache',
			(rng) => {
				const entries: number[] = [];
				for (let left = 100; left > 0;) {
					const size = rng.int(1, Math.min(left, 25));
					entries.push(size);
					left -= size;
				}
				return { entries, incoming: rng.int(1, 25) };
			},
			async ({ entries, incoming }) => {
				for (const full of [false, true]) {
					const { fake, cache } = setup(100);
					for (const [i, bytes] of entries.entries()) await cache.put(url(i), image(bytes));
					if (full) fake().hardCap = 0;
					const put = cache.put(url(entries.length), image(incoming));
					if (full) {
						await expect(put).rejects.toMatchObject({ name: 'QuotaExceededError' });
						expect(100 - fake().totalBytes()).toBeLessThanOrEqual(Math.max(incoming * 2, 25));
					} else {
						await put;
						let first = 0;
						let total = 100 + incoming;
						while (total > 90) total -= entries[first++];
						expect([...fake().entries.keys()]).toEqual([...entries, incoming].map((_, i) => url(i)).slice(first));
						expect(fake().peakBytes).toBeLessThanOrEqual(100);
					}
				}
			}
		);
	});

	it('SW-1 & P1#3/#4: pre-trims, deletes stale oversized entry, accounts decoded gzip bytes, and caps QuotaExceededError eviction', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		for (let n = 0; n < 5; n++) await cache.put(url(n), image(20));
		await cache.put(url(5), image(20));
		// 先腾挪再写入：瞬态峰值绝不超过 budget。
		expect(fake.peakBytes).toBeLessThanOrEqual(100);

		// 同一地址更新后超出 1/4 上限时必须删掉旧缓存，避免离线回退读到过期数据。
		expect(await cache.match(url(5))).toBeDefined();
		await cache.put(url(5), image(30));
		expect(await cache.match(url(5))).toBeUndefined();

		// 即使带了压缩后的 Content-Length，只要存在 Content-Encoding 就必须按解压后 blob 真实字节计账并剥离头。
		const compressedWithLength = new Response(new Uint8Array(18), {
			headers: { 'content-encoding': 'gzip', 'content-length': '4' }
		});
		await cache.put(url(6), compressedWithLength);
		const stored = await fake.match(url(6));
		expect(stored?.headers.get('content-length')).toBe('18');
		expect(stored?.headers.get('content-encoding')).toBeNull();

		// 适度配额收紧抛 QuotaExceededError 时在单次上限内淘汰旧条目并重试成功。
		fake.hardCap = 58;
		await cache.put(url(7), image(20));
		expect(fake.totalBytes()).toBeLessThanOrEqual(58);
		expect(await cache.match(url(7))).toBeDefined();

		// 外部满盘（不可能塞进单条）时限制淘汰上限并放弃本次写入，保住已有离线书而非淘空全库。
		const { fake: current2, cache: cache2 } = setup(200);
		const fake2 = current2();
		for (let n = 0; n < 8; n++) await cache2.put(url(n), image(20));
		expect(fake2.entries.size).toBe(8);
		fake2.hardCap = 10;
		await expect(cache2.put(url(9), image(20))).rejects.toMatchObject({ name: 'QuotaExceededError' });
		expect(fake2.entries.size).toBeGreaterThanOrEqual(5);
		expect(await cache2.match(url(7))).toBeDefined();

		// Codex P1#4 反例：budget=100、已有 [15, 24]，写 2 持续 QuotaExceededError，
		// 每轮首项也不豁免 maxEvictBytes=25 上限，只淘汰 15 字节并保留 24 字节条目（绝不删光 39）。
		const { fake: current3, cache: cache3 } = setup(100);
		const fake3 = current3();
		await cache3.put(url(0), image(15));
		await cache3.put(url(1), image(24));
		fake3.hardCap = 1;
		await expect(cache3.put(url(2), image(2))).rejects.toMatchObject({ name: 'QuotaExceededError' });
		expect(fake3.totalBytes()).toBe(24);
		expect(await cache3.match(url(0))).toBeUndefined();
		expect(await cache3.match(url(1))).toBeDefined();
	});

	it('P1#3: cold-start entrySize measures decoded body for pre-existing encoded entries', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		// 模拟重启前遗留在 Cache Storage 中带 Content-Encoding 与压缩 Content-Length 的条目（实际 25 字节）。
		for (let n = 0; n < 4; n++) {
			await fake.put(
				url(n),
				new Response(new Uint8Array(25), {
					headers: { 'content-encoding': 'gzip', 'content-length': '5' }
				})
			);
		}
		// 实际已占 100 字节；再存 20 字节应触发淘汰而非误判为仅占 20 字节。
		await cache.put(url(4), image(20));
		expect(fake.entries.size).toBeLessThan(5);
	});

	it('Phase D perf: avoids cache.keys() / cache.match() scans during trim after initial load', async () => {
		const { fake: current, cache } = setup(100);
		const fake = current();
		await cache.put(url(0), image(20));
		const keysAfterCold = fake.keysCalls;
		const matchAfterCold = fake.matchCalls;
		for (let n = 1; n <= 12; n++) await cache.put(url(n), image(20));
		expect(fake.keysCalls).toBe(keysAfterCold);
		expect(fake.matchCalls).toBe(matchAfterCold);
		expect(fake.totalBytes()).toBeLessThanOrEqual(100);
	});

	it('SW-2a: match() waits for an in-flight clear() and never serves pre-purge entries', async () => {
		let fake = new FakeCache();
		await fake.put(url(0), image(20));
		const gate = Promise.withResolvers<void>();
		const origPut = fake.put.bind(fake);
		fake.put = async (u, r) => {
			await gate.promise;
			return origPut(u, r);
		};
		const storage = {
			open: async () => fake as unknown as Cache,
			delete: async () => {
				fake = new FakeCache();
				return true;
			}
		};
		const cache = new BoundedCache('pages', async () => 100, storage);
		const slowWrite = cache.put(url(1), image(20));
		const clearing = cache.clear();
		// clear() 排在 slowWrite 之后，此时发起的 match() 绝不能命中清理前的 url(0)。
		const matched = cache.match(url(0));
		gate.resolve();
		await Promise.all([slowWrite, clearing]);
		expect(await matched).toBeUndefined();
	});

	it('property: random put/remove/clear/quota sequences preserve budget, 1/4 cap, and freshness', async () => {
		type Op =
			| { kind: 'put'; key: number; size: number; sized: boolean; current: boolean; gzip: boolean }
			| { kind: 'remove'; key: number; current: boolean }
			| { kind: 'clear' }
			| { kind: 'cap'; cap: number | null };
		await forAllAsync(
			'bounded-cache',
			(rng) => ({
				budget: rng.pick([0, 40, 80, 100, 200]),
				ops: rng.array(1, 30, (r): Op => {
					const roll = r.int(0, 9);
					if (roll <= 5) {
						return {
							kind: 'put',
							key: r.int(0, 7),
							size: r.int(0, 40),
							sized: r.bool(0.75),
							current: r.bool(0.85),
							gzip: r.bool(0.25)
						};
					}
					if (roll <= 7) return { kind: 'remove', key: r.int(0, 7), current: r.bool(0.85) };
					if (roll === 8) return { kind: 'clear' };
					return { kind: 'cap', cap: r.bool(0.5) ? null : r.int(25, 90) };
				})
			}),
			async ({ budget, ops }) => {
				const { fake, cache } = setup(budget);
				for (const op of ops) {
					if (op.kind === 'cap') {
						fake().hardCap = op.cap;
						continue;
					}
					if (op.kind === 'clear') {
						await cache.clear();
						expect(fake().entries.size).toBe(0);
						expect(await cache.match(url(0))).toBeUndefined();
						continue;
					}
					if (op.kind === 'remove') {
						await cache.remove(url(op.key), () => op.current);
						if (op.current) expect(await cache.match(url(op.key))).toBeUndefined();
					} else {
						const headers: Record<string, string> = {};
						if (op.sized) headers['content-length'] = String(op.size);
						if (op.gzip) headers['content-encoding'] = 'gzip';
						const resp = new Response(new Uint8Array(op.size), { headers });
						const cap = fake().hardCap;
						let threwQuota = false;
						try {
							await cache.put(url(op.key), resp, () => op.current);
						} catch (err) {
							if (err instanceof Error && err.name === 'QuotaExceededError') threwQuota = true;
							else throw err;
						}
						if (op.current && (budget <= 0 || op.size > budget * 0.25)) {
							expect(await cache.match(url(op.key))).toBeUndefined();
						} else if (op.current && !threwQuota && (cap === null || op.size <= cap)) {
							const got = await cache.match(url(op.key));
							expect(got).toBeDefined();
							if (op.gzip || !op.sized || op.size <= 0) {
								expect(got?.headers.get('content-encoding')).toBeNull();
								expect(got?.headers.get('content-length')).toBe(String(op.size));
							}
						}
					}
					// 不变量：任意操作后每条 <= 0.25*budget 且总计及峰值均 <= budget。
					const currentFake = fake();
					expect(currentFake.totalBytes()).toBeLessThanOrEqual(budget);
					expect(currentFake.peakBytes).toBeLessThanOrEqual(budget);
					for (const entry of currentFake.entries.values()) {
						expect(Number(entry.headers.get('content-length')) || 0).toBeLessThanOrEqual(budget * 0.25);
					}
				}
			},
			{
				runs: 60,
				shrink: ({ budget, ops }) => [...shrinkArray(ops)].map((o) => ({ budget, ops: o }))
			}
		);
	});
});
