import { SvelteMap, SvelteSet } from 'svelte/reactivity';

// 正在提交的“归档:分类”，分类勾选和书签按钮共用。放在模块里而不是组件里：阅读器关掉菜单会
// 销毁组件，重新打开时也要知道上一次的请求还没回来，同一本书的同一个分类不能同时有两个请求，
// 否则先发的 DELETE 和后发的 PUT 可能倒序提交。
export const pending = new SvelteSet<string>();

export function pendingKey(archive: number, category: number): string {
	return `${archive}:${category}`;
}

// 这次打开网页以来在这里加进或移出的归档分类，按归档 ID 分桶存放，
// 使单本改分类时只触发该书的响应式订阅，避免列表视图 O(R×C) 全量广播。
type Change = { member: boolean; revision: number };
const changed = new SvelteMap<number, SvelteMap<number, Change>>();
let rev = 0;

/** 书签只查一个分类，不必重建整份成员列表。 */
export function isMember(archive: number, category: number, loaded: number[]): boolean {
	return changed.get(archive)?.get(category)?.member ?? loaded.includes(category);
}

/** 这本书现在所在的静态分类：页面加载的 `loaded` 加上这里改过的。 */
export function membersOf(archive: number, loaded: number[]): number[] {
	const overrides = changed.get(archive);
	if (!overrides) return loaded;
	const members = loaded.filter((category) => !overrides.has(category));
	for (const [category, { member }] of overrides) {
		if (member) members.push(category);
	}
	return members;
}

/** 记下把这本书加进或移出一个分类。 */
export function setMember(archive: number, category: number, member: boolean) {
	rev++;
	let overrides = changed.get(archive);
	if (!overrides) {
		overrides = new SvelteMap();
		changed.set(archive, overrides);
	}
	const previous = overrides.get(category);
	if (previous?.member === member) previous.revision = rev;
	else overrides.set(category, { member, revision: rev });
}

/** 写请求提交成功后再次推进对账版本，防止写前已发出的旧详情 GET 误撤已确认的分类改动。 */
export function confirmMember(archive: number, category: number, member: boolean) {
	setMember(archive, category, member);
}

/** 开始拉取归档详情前取一个版本标记，响应返回后交给 `reconcileMembers`。 */
export function memberMark(): number {
	return rev;
}

/**
 * 拿到来自服务端数据库的最新归档详情后，清理早于该次请求、不在提交中、且与服务端现状冲突的本地覆盖，
 * 避免别的设备或 HTTP API 移出/加入分类后本地旧覆盖永久遮蔽真实状态。
 */
export function reconcileMembers(archive: number, serverCategories: readonly number[], mark: number) {
	const overrides = changed.get(archive);
	if (!overrides) return;
	const present = new Set(serverCategories);
	for (const [category, { member, revision }] of overrides) {
		if (pending.has(pendingKey(archive, category))) continue;
		if (revision <= mark && member !== present.has(category)) overrides.delete(category);
	}
	if (overrides.size === 0) changed.delete(archive);
}

/** 批量改了分类成员以后，以服务端重新加载的数据为准。 */
export function forgetMembers() {
	rev++;
	changed.clear();
}
