// 零外部依赖的确定性属性测试辅助：SplitMix64 PRNG + 最小反例缩减。

const MASK64 = (1n << 64n) - 1n;

export class Rng {
	#state: bigint;

	constructor(seed: bigint) {
		this.#state = seed & MASK64;
	}

	nextU64(): bigint {
		this.#state = (this.#state + 0x9e3779b97f4a7c15n) & MASK64;
		let z = this.#state;
		z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK64;
		z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK64;
		return (z ^ (z >> 31n)) & MASK64;
	}

	nextU32(): number {
		return Number(this.nextU64() & 0xffffffffn);
	}

	/** 闭区间 `[min, max]` 内的随机整数。 */
	int(min: number, max: number): number {
		if (max <= min) return min;
		return min + (this.nextU32() % (max - min + 1));
	}

	bool(probability = 0.5): boolean {
		return this.nextU32() / 0x100000000 < probability;
	}

	pick<T>(items: readonly T[]): T {
		return items[this.int(0, items.length - 1)];
	}

	shuffle<T>(items: readonly T[]): T[] {
		const copy = [...items];
		for (let i = copy.length - 1; i > 0; i--) {
			const j = this.int(0, i);
			[copy[i], copy[j]] = [copy[j], copy[i]];
		}
		return copy;
	}

	array<T>(minLen: number, maxLen: number, gen: (rng: Rng) => T): T[] {
		const len = this.int(minLen, maxLen);
		const out: T[] = [];
		for (let i = 0; i < len; i++) out.push(gen(this));
		return out;
	}

	string(minLen: number, maxLen: number, alphabet: string): string {
		const len = this.int(minLen, maxLen);
		let out = '';
		for (let i = 0; i < len; i++) out += alphabet[this.int(0, alphabet.length - 1)];
		return out;
	}
}

export function* shrinkString(value: string): Iterable<string> {
	if (value.length === 0) return;
	yield '';
	if (value.length > 1) {
		yield value.slice(0, Math.floor(value.length / 2));
		yield value.slice(Math.floor(value.length / 2));
	}
	for (let i = 0; i < value.length; i++) {
		yield value.slice(0, i) + value.slice(i + 1);
	}
}

export function* shrinkArray<T>(items: readonly T[]): Iterable<T[]> {
	if (items.length === 0) return;
	yield [];
	if (items.length > 1) {
		yield items.slice(0, Math.floor(items.length / 2));
		yield items.slice(Math.floor(items.length / 2));
	}
	for (let i = 0; i < items.length; i++) {
		yield [...items.slice(0, i), ...items.slice(i + 1)];
	}
}

export interface PropOptions<T> {
	runs?: number;
	seed?: bigint;
	shrink?: (value: T) => Iterable<T>;
	maxShrinks?: number;
}

function formatFailure(name: string, seed: bigint, run: number, steps: number, input: unknown, error: unknown) {
	const detail = error instanceof Error ? error.message : String(error);
	let serialized: string;
	try {
		serialized = JSON.stringify(input);
	} catch {
		serialized = String(input);
	}
	return new Error(
		`[prop:${name}] seed=0x${seed.toString(16)} run=${run} shrunk=${steps} input=${serialized}\n${detail}`
	);
}

/** 同步属性测试：固定 seed 可复现，失败时自动贪心缩减出最小反例。 */
export function forAll<T>(
	name: string,
	gen: (rng: Rng) => T,
	prop: (value: T) => void,
	options: PropOptions<T> = {}
) {
	const runs = options.runs ?? 200;
	const seed = options.seed ?? 0x51a7_c0de_2026n;
	const maxShrinks = options.maxShrinks ?? 64;
	const rng = new Rng(seed);
	for (let run = 0; run < runs; run++) {
		let input = gen(rng);
		try {
			prop(input);
		} catch (firstError) {
			let lastError = firstError;
			let steps = 0;
			if (options.shrink) {
				while (steps < maxShrinks) {
					let shrunk = false;
					for (const candidate of options.shrink(input)) {
						try {
							prop(candidate);
						} catch (err) {
							input = candidate;
							lastError = err;
							steps++;
							shrunk = true;
							break;
						}
					}
					if (!shrunk) break;
				}
			}
			throw formatFailure(name, seed, run, steps, input, lastError);
		}
	}
}

/** 异步属性测试：用于并发交错状态机与 Service Worker 模型检查。 */
export async function forAllAsync<T>(
	name: string,
	gen: (rng: Rng) => T,
	prop: (value: T) => Promise<void>,
	options: PropOptions<T> = {}
) {
	const runs = options.runs ?? 80;
	const seed = options.seed ?? 0x51a7_a5c0_2026n;
	const maxShrinks = options.maxShrinks ?? 32;
	const rng = new Rng(seed);
	for (let run = 0; run < runs; run++) {
		let input = gen(rng);
		try {
			await prop(input);
		} catch (firstError) {
			let lastError = firstError;
			let steps = 0;
			if (options.shrink) {
				while (steps < maxShrinks) {
					let shrunk = false;
					for (const candidate of options.shrink(input)) {
						try {
							await prop(candidate);
						} catch (err) {
							input = candidate;
							lastError = err;
							steps++;
							shrunk = true;
							break;
						}
					}
					if (!shrunk) break;
				}
			}
			throw formatFailure(name, seed, run, steps, input, lastError);
		}
	}
}
