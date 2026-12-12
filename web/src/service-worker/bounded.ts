// 有容量上限的 Cache Storage。一张原图最大能到 25 MB，不限的话读几本书就能占掉几个 GB。

/** 删到上限的这个比例以下再停，免得每存一张就删一张。 */
const TRIM_TARGET = 0.9;
/** 单个响应超过上限的这个比例就不存，免得一张大图把其他缓存全挤掉。 */
const MAX_ENTRY = 0.25;
/** 遇到 QuotaExceededError 时最多重试的轮数，防止单条坏写入淘空整套离线缓存。 */
const MAX_QUOTA_RETRIES = 4;
/** 只写入 Cache Storage 的请求键，不随网络请求发出。 */
const SIZE_HEADER = 'x-shuku-cache-bytes';

/**
 * 按存入的先后淘汰：Cache Storage 的 `keys()` 按存入顺序返回，`put` 同一个地址会移到最后。
 * 命中缓存时不调整顺序（那要把整张图再写一遍），所以是先进先出，近似“最近读的书留着”。
 */
export class BoundedCache {
	/** 内存索引（按写入先后排序），避免每次淘汰全量扫描 Cache Storage。 */
	#sizes: Map<string, number> | null = null;
	#total = 0;
	#lastBudget = Infinity;
	#queue: Promise<void> = Promise.resolve();
	/** 有清空操作排队或进行中时，`match` 必须等它结束，防止命中清理前的旧缓存。 */
	#clearing: Promise<void> | null = null;

	constructor(
		private readonly name: string,
		/** 上限可能要问 `navigator.storage.estimate()`，所以是异步的。 */
		private readonly budget: () => Promise<number>,
		private readonly storage: Pick<CacheStorage, 'open' | 'delete'> = caches
	) {}

	async match(url: string): Promise<Response | undefined> {
		while (this.#clearing) await this.#clearing;
		return (await this.storage.open(this.name)).match(url);
	}

	/** 刚确认写入或删除就断网时，先等之前排队的本地改动完成。 */
	async matchAfterWrites(url: string) {
		await this.#queue;
		return this.match(url);
	}

	/**
	 * 存入一个响应。超过上限时从最早存入的开始删。轮到写入时 `current()` 为假就不写，
	 * 用来丢掉退出登录之前发出、之后才返回的请求。
	 */
	put(url: string, response: Response, current: () => boolean = () => true): Promise<void> {
		return this.#enqueue(() => (current() ? this.#write(url, response) : undefined));
	}

	/** 在同一写队列里读、改、写，较早的进度回复不能盖掉新位置。 */
	update(url: string, current: () => boolean, change: (cached?: Response) => Promise<Response | undefined>) {
		return this.#enqueue(async () => {
			if (!current()) return;
			const response = await change(await (await this.storage.open(this.name)).match(url));
			if (response) await this.#write(url, response);
		});
	}

	remove(url: string, current: () => boolean) {
		return this.#enqueue(async () => {
			if (current()) await this.#deleteEntry(await this.storage.open(this.name), url);
		});
	}

	async #write(url: string, response: Response) {
		const budget = await this.budget();
		const cache = await this.storage.open(this.name);
		const sizes = await this.#index(cache, budget);
		if (budget <= 0) return;
		const encoded = response.headers.has('content-encoding');
		// 带 Content-Encoding 时 Content-Length 可能是压缩后长度，必须经 blob() 按解压后的实际字节计账并剥离该头。
		let size = encoded ? NaN : Number(response.headers.get('content-length'));
		if (!Number.isSafeInteger(size) || size <= 0) {
			const body = await response.blob();
			size = body.size;
			const headers = new Headers(response.headers);
			headers.set('content-length', String(size));
			headers.delete('content-encoding');
			response = new Response(body, {
				status: response.status,
				statusText: response.statusText,
				headers
			});
		}
		const vary = response.headers.get('vary')?.toLowerCase().split(',').map((v) => v.trim());
		if (size > budget * MAX_ENTRY || vary?.includes('*')) {
			// 响应涨过单条上限时清掉同地址旧缓存，免得离线回退返回过期数据。
			await this.#deleteEntry(cache, url);
			return;
		}

		// 替换时旧响应的 Vary 也参与匹配，用原来的空请求头，避免留下同 URL 的两个变体。
		const key = sizes.has(url) || vary?.includes(SIZE_HEADER)
			? url
			: new Request(url, { headers: { [SIZE_HEADER]: String(size) } });
		const limit = Math.max(size * 2, budget * MAX_ENTRY);
		const before = this.#total;
		const projected = before - (sizes.get(url) ?? 0) + size;
		let deferred: string[] = [];
		if (projected > budget) {
			let victims: string[] = [];
			let freed = 0;
			for (const [oldest, bytes] of sizes) {
				if (oldest === url) continue;
				if (projected - freed <= budget) {
					// 写入前只腾出必要空间，成功后再按 FIFO 删到 90%。
					deferred.push(oldest);
				} else if (freed + bytes > limit) {
					// 连最小前缀都超出失败预算时，freed < size 且 limit >= 2 * size，
					// 这一项单独就够用，前面的几项留到成功后再删。
					deferred = victims;
					victims = [oldest];
				} else {
					victims.push(oldest);
				}
				freed += bytes;
				if (projected - freed <= budget * TRIM_TARGET) break;
			}
			for (const victim of victims) await this.#deleteEntry(cache, victim);
		}
		await this.#putWithEviction(cache, sizes, key, response, size, limit - (before - this.#total));
		this.#total += size - (sizes.get(url) ?? 0);
		sizes.delete(url);
		sizes.set(url, size);
		for (const victim of deferred) if (sizes.has(victim)) await this.#deleteEntry(cache, victim);
	}

	/** 删掉整个缓存。排在已经开始的写入后面，所以删完以后不会再有旧的写入。 */
	clear(): Promise<void> {
		const step = this.#enqueue(async () => {
			await this.storage.delete(this.name);
			this.#sizes = new Map();
			this.#total = 0;
		});
		const done = step.catch(() => {});
		this.#clearing = done;
		void done.finally(() => {
			if (this.#clearing === done) this.#clearing = null;
		});
		return step;
	}

	#enqueue(task: () => Promise<void> | undefined): Promise<void> {
		const step = this.#queue.then(task);
		this.#queue = step.catch(() => {});
		return step;
	}

	async #index(cache: Cache, budget: number): Promise<Map<string, number>> {
		if (this.#sizes === null) {
			const keys = await cache.keys();
			const sizes = await Promise.all(keys.map((key) => entrySize(cache, key)));
			this.#sizes = new Map(keys.map((key, i) => [key.url, sizes[i]]));
			this.#total = sizes.reduce((sum, size) => sum + size, 0);
		}
		// Worker 重启后浏览器配额可能已缩小。先按新上限清理旧缓存，再计算本次写入的淘汰预算。
		if (budget < this.#lastBudget) {
			for (const [url, size] of this.#sizes) {
				if (budget <= 0 || size > budget * MAX_ENTRY) await this.#deleteEntry(cache, url);
			}
			for (const url of this.#sizes.keys()) {
				if (this.#total <= budget) break;
				await this.#deleteEntry(cache, url);
			}
		}
		this.#lastBudget = budget;
		return this.#sizes;
	}

	async #deleteEntry(cache: Cache, url: string) {
		await cache.delete(url);
		if (this.#sizes) {
			this.#total -= this.#sizes.get(url) ?? 0;
			this.#sizes.delete(url);
		}
	}

	async #putWithEviction(
		cache: Cache,
		sizes: Map<string, number>,
		key: Request | string,
		response: Response,
		size: number,
		maxEvictBytes: number
	) {
		const url = typeof key === 'string' ? key : key.url;
		let evictedBytes = 0;
		let round = 0;
		let current = response;
		while (true) {
			const canRetry = round < MAX_QUOTA_RETRIES && sizes.size > 0 && evictedBytes < maxEvictBytes;
			const backup = canRetry ? current.clone() : null;
			try {
				await cache.put(key, current);
				void backup?.body?.cancel().catch(() => {});
				return;
			} catch (error) {
				if (!isQuotaError(error) || !backup) {
					void backup?.body?.cancel().catch(() => {});
					throw error;
				}
				// 限制单次失败写入可淘汰的总字节与轮数（含每轮首项在内绝不超出 maxEvictBytes），
				// 避免外部存储满盘时把已有离线书全部清空。
				const roundTarget = Math.min(maxEvictBytes - evictedBytes, Math.max(size, 1) * (1 << round));
				let roundFreed = 0;
				let removed = 0;
				for (const [oldest, entryBytes] of sizes) {
					if (oldest === url) continue;
					if (evictedBytes + entryBytes > maxEvictBytes) break;
					await this.#deleteEntry(cache, oldest);
					evictedBytes += entryBytes;
					roundFreed += entryBytes;
					removed++;
					if (roundFreed >= roundTarget || evictedBytes >= maxEvictBytes) break;
				}
				if (removed === 0) {
					void backup.body?.cancel().catch(() => {});
					throw error;
				}
				round++;
				current = backup;
			}
		}
	}
}

function isQuotaError(error: unknown): boolean {
	return (
		typeof error === 'object' &&
		error !== null &&
		'name' in error &&
		(error as { name: unknown }).name === 'QuotaExceededError'
	);
}

async function entrySize(cache: Cache, key: Request): Promise<number> {
	// keys() 已带回新条目的大小，只有旧版本或未标记的键需要逐个读响应。
	const stored = Number(key.headers.get(SIZE_HEADER) ?? NaN);
	if (Number.isSafeInteger(stored) && stored >= 0) return stored;
	const response = await cache.match(key);
	if (!response) return 0;
	if (!response.headers.has('content-encoding')) {
		const len = Number(response.headers.get('content-length'));
		if (Number.isSafeInteger(len) && len > 0) return len;
	}
	return (await response.blob()).size;
}
