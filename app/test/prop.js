/** 零依赖确定性属性测试工具（SplitMix64 + 极简收缩） */

const MASK64 = (1n << 64n) - 1n;

/**
 * 确定性 64 位 PRNG，保证失败用例可通过种子重现。
 */
export function splitmix64(seed = 0x5eed1234n) {
	let state = BigInt(seed) & MASK64;
	const nextU64 = () => {
		state = (state + 0x9e3779b97f4a7c15n) & MASK64;
		let z = state;
		z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK64;
		z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK64;
		return (z ^ (z >> 31n)) & MASK64;
	};
	const int = (min, max) => {
		const span = BigInt(max - min + 1);
		return min + Number(nextU64() % span);
	};
	const bool = () => (nextU64() & 1n) === 1n;
	const pick = (items) => items[int(0, items.length - 1)];
	const string = (alphabet, minLen, maxLen) => {
		const len = int(minLen, maxLen);
		let out = '';
		for (let i = 0; i < len; i++) out += pick(alphabet);
		return out;
	};
	const array = (minLen, maxLen, itemGen) => {
		const len = int(minLen, maxLen);
		const out = [];
		for (let i = 0; i < len; i++) out.push(itemGen());
		return out;
	};
	return { int, bool, pick, string, array };
}

function defaultShrinkCandidates(value) {
	if (Array.isArray(value)) {
		if (value.length <= 1) return [];
		const out = [];
		for (let i = 0; i < value.length; i++) {
			out.push([...value.slice(0, i), ...value.slice(i + 1)]);
		}
		return out;
	}
	if (value && typeof value === 'object') {
		const out = [];
		for (const [k, v] of Object.entries(value)) {
			if (!Array.isArray(v)) continue;
			for (const smaller of defaultShrinkCandidates(v)) {
				out.push({ ...value, [k]: smaller });
			}
		}
		return out;
	}
	return [];
}

/**
 * 运行 `runs` 次属性校验；失败时沿候选结构收缩并报告种子与最小反例。
 */
export async function forall(label, gen, check, { runs = 100, seed = 0x9e3779b9n, shrink = defaultShrinkCandidates } = {}) {
	const rng = splitmix64(seed);
	for (let i = 0; i < runs; i++) {
		const sample = gen(rng, i);
		try {
			await check(sample, i);
		} catch (firstErr) {
			let best = sample;
			let bestErr = firstErr;
			for (let step = 0; step < 32; step++) {
				let improved = false;
				for (const candidate of shrink(best)) {
					try {
						await check(candidate, i);
					} catch (err) {
						best = candidate;
						bestErr = err;
						improved = true;
						break;
					}
				}
				if (!improved) break;
			}
			const detail = bestErr instanceof Error ? bestErr.message : String(bestErr);
			throw new Error(`[${label}] seed=${seed} run=${i} 反例=${JSON.stringify(best)}: ${detail}`);
		}
	}
}
