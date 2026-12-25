<script lang="ts">
	import type { UpscaleInfo } from '#lib/api.ts';
	import {
		MOTIONS,
		settings,
		TURN_GESTURES,
		WEBTOON_WIDTH,
		type Direction,
		type TurnDirection
	} from '#lib/settings.svelte.ts';
	import ThemePicker from '#lib/ThemePicker.svelte';
	import type { UpscalePrefetch } from '#lib/upscale.ts';

	let {
		bookId,
		detectedWebtoon,
		webtoon,
		mode,
		bookDirection,
		touchDevice,
		upscale,
		upscaleFactor,
		onresetHalf,
		onsplitwidechange
	}: {
		bookId: number;
		detectedWebtoon: boolean;
		webtoon: boolean;
		mode: 'paged' | 'scroll';
		bookDirection: Direction;
		touchDevice: boolean;
		upscale: UpscaleInfo | undefined;
		upscaleFactor: number;
		onresetHalf: () => void;
		onsplitwidechange: () => void;
	} = $props();

	const prefs = settings();

	const yesNo: readonly [boolean, string][] = [
		[true, '开'],
		[false, '关']
	];
	const upscalePrefetchOptions: readonly [UpscalePrefetch, string][] = [
		[0, '关'],
		[1, '1'],
		[2, '2'],
		[3, '3'],
		[5, '5']
	];

	function update(change: () => void) {
		change();
		prefs.save();
	}

	/** `undefined` 表示回到按宽高比自动判断。 */
	function setWebtoon(value: boolean | undefined) {
		update(() => {
			const { [bookId]: _, ...others } = prefs.webtoon;
			prefs.webtoon = value === undefined ? others : { ...others, [bookId]: value };
		});
	}

	/** `undefined` 表示跟随设备默认的书本方向。 */
	function setBookDirection(value: Direction | undefined) {
		update(() => {
			const { [bookId]: _, ...others } = prefs.bookDirection;
			prefs.bookDirection = value === undefined ? others : { ...others, [bookId]: value };
		});
		onresetHalf();
	}

	/** `undefined` 表示跟随设备默认的竖屏拆跨页开关。 */
	function setBookSplitWide(value: boolean | undefined) {
		update(() => {
			const { [bookId]: _, ...others } = prefs.bookSplitWide;
			prefs.bookSplitWide = value === undefined ? others : { ...others, [bookId]: value };
		});
		onsplitwidechange();
	}

	let pagedSettings = $derived([
		{
			label: '书本方向',
			options: [
				['rtl', '右→左', '日漫等从右往左读的作品'],
				['ltr', '左→右', '国漫、美漫等从左往右读的作品']
			] as const,
			current: prefs.direction,
			hint: '日漫选“右→左”，国漫、美漫等选“左→右”；决定横屏双页排布和竖屏拆跨页顺序。',
			compact: false,
			pick: (v: Direction) => {
				prefs.direction = v;
				if (prefs.bookDirection[bookId] === undefined) onresetHalf();
			}
		},
		{
			label: '翻页方向',
			options: [['follow', '跟随', '跟随书本方向'], ...TURN_GESTURES] as const,
			current: prefs.turnDirection,
			hint: `选择如何翻到下一页；“跟随”按书本方向（当前${bookDirection === 'rtl' ? '点左侧 / 右滑' : '点右侧 / 左滑'}）。`,
			compact: true,
			pick: (v: TurnDirection) => (prefs.turnDirection = v)
		},
		{
			label: '缩放',
			options: [['screen', '整页'], ['width', '适应宽度']] as const,
			current: prefs.fit,
			hint: undefined,
			compact: false,
			pick: (v: 'screen' | 'width') => (prefs.fit = v)
		},
		{
			label: '滚轮翻页',
			options: yesNo,
			current: prefs.wheelTurn,
			hint: undefined,
			compact: false,
			pick: (v: boolean) => (prefs.wheelTurn = v)
		},
		{
			label: '竖屏拆跨页',
			options: [[true, '自动'], [false, '关']] as const,
			current: prefs.splitWide,
			hint: '仅拆分宽高比 ≥ 1.2 的跨页图，略宽单页保持整张',
			compact: false,
			pick: (v: boolean) => {
				prefs.splitWide = v;
				onsplitwidechange();
			}
		},
		{
			label: '横屏双页',
			options: yesNo,
			current: prefs.spread,
			hint: undefined,
			compact: false,
			pick: (v: boolean) => (prefs.spread = v)
		}
	]);
</script>

{#snippet segmented<T>(
	label: string,
	options: readonly (readonly [T, string, string?])[],
	value: T,
	pick: (next: T) => void,
	compact = false,
	hint?: string
)}
	{#if hint}
		<span class="picker-label">{label}</span>
		<div class="setting-stack">
			<div class="segmented" class:compact role="group" aria-label={label}>
				{#each options as [item, text, itemHint] (item)}
					<button
						class:on={value === item}
						aria-pressed={value === item}
						title={itemHint}
						onclick={() => pick(item)}>{text}</button
					>
				{/each}
			</div>
			<p class="setting-hint">{hint}</p>
		</div>
	{:else}
		<span>{label}</span>
		<div class="segmented" class:compact role="group" aria-label={label}>
			{#each options as [item, text, itemHint] (item)}
				<button
					class:on={value === item}
					aria-pressed={value === item}
					title={itemHint}
					onclick={() => pick(item)}>{text}</button
				>
			{/each}
		</div>
	{/if}
{/snippet}

<div class="settings">
	<section class="settings-group" aria-label="这本书的阅读设置">
		<h3>这本书</h3>
		<div class="settings-fields">
			{@render segmented(
				'条漫',
				[[undefined, `自动（${detectedWebtoon ? '是' : '否'}）`], ...yesNo],
				prefs.webtoon[bookId],
				setWebtoon,
				true
			)}
			{#if mode === 'paged'}
				{@render segmented(
					'书本方向',
					[
						[undefined, '跟随', `跟随设备（${prefs.direction === 'rtl' ? '右→左' : '左→右'}）`],
						['rtl', '右→左', '日漫等从右往左读的作品'],
						['ltr', '左→右', '国漫、美漫等从左往右读的作品']
					],
					prefs.bookDirection[bookId],
					setBookDirection,
					true,
					`日漫选“右→左”，国漫、美漫等选“左→右”；“跟随”当前为${prefs.direction === 'rtl' ? '右→左' : '左→右'}。`
				)}
				{@render segmented(
					'竖屏拆跨页',
					[
						[undefined, '跟随', `跟随设备（${prefs.splitWide ? '自动' : '关'}）`],
						[true, '自动'],
						[false, '关']
					],
					prefs.bookSplitWide[bookId],
					setBookSplitWide,
					true,
					`“跟随”当前为${prefs.splitWide ? '自动' : '关'}。`
				)}
			{/if}
		</div>
	</section>
	<section class="settings-group" aria-label="这台设备的阅读设置">
		<h3>这台设备</h3>
		<div class="settings-fields">
			{#if webtoon}
				<span>条漫宽度</span>
				<label class="width">
					<input
						type="range"
						min={WEBTOON_WIDTH.min}
						max={WEBTOON_WIDTH.max}
						step={WEBTOON_WIDTH.step}
						value={prefs.webtoonWidth}
						oninput={(event) =>
							update(() => (prefs.webtoonWidth = Number(event.currentTarget.value)))}
						aria-label="条漫宽度"
					/>
					<span>{prefs.webtoonWidth}px</span>
				</label>
			{:else}
				{@render segmented(
					'阅读方式',
					[['paged', '翻页'], ['scroll', '滚动']] as const,
					prefs.mode,
					(v) => update(() => (prefs.mode = v))
				)}
			{/if}
			{#if mode === 'paged'}
				{#each pagedSettings as item (item.label)}
					{@render segmented(
						item.label,
						item.options,
						item.current,
						(v) => update(() => item.pick(v as never)),
						item.compact,
						item.hint
					)}
				{/each}
			{/if}
			{#if touchDevice}
				{@render segmented(
					'图片',
					[['auto', '按屏幕', '按屏幕取缩小的图，放大时换原图'], ['original', '原图']] as const,
					prefs.quality,
					(q) => update(() => (prefs.quality = q))
				)}
			{/if}
			{#if upscale?.enabled}
				<span class="picker-label">超分 {upscaleFactor}x</span>
				<div class="setting-stack">
					<div class="segmented" role="group" aria-label="超分 {upscaleFactor}x">
						{#each yesNo as [item, text] (item)}
							<button
								class:on={prefs.upscale === item}
								aria-pressed={prefs.upscale === item}
								onclick={() => update(() => (prefs.upscale = item))}>{text}</button
							>
						{/each}
					</div>
					<p class="setting-hint">仅对长边 ≤ {upscale.max_edge}px 的低清页生效</p>
				</div>
				{#if prefs.upscale}
					<span class="picker-label">预超分页数</span>
					<div class="setting-stack">
						<div class="segmented compact" role="group" aria-label="预超分页数">
							{#each upscalePrefetchOptions as [item, text] (item)}
								<button
									class:on={prefs.upscalePrefetch === item}
									aria-pressed={prefs.upscalePrefetch === item}
									onclick={() => update(() => (prefs.upscalePrefetch = item))}>{text}</button
								>
							{/each}
						</div>
						<p class="setting-hint">提前在后台超分后续页数，0 表示只超分屏幕内的页面</p>
					</div>
				{/if}
			{/if}
			<span class="picker-label">配色</span>
			<ThemePicker />
			{@render segmented('滑动动画', MOTIONS, prefs.motion, (key) =>
				update(() => (prefs.motion = key))
			)}
		</div>
	</section>
</div>

<style>
	.settings {
		flex: 0 1 auto;
		min-height: 0;
		overflow-y: auto;
		display: grid;
		align-content: start;
		gap: 1.4rem;
		padding-bottom: 1.25rem;
		font-size: var(--fs-sm);
		color: var(--fg);
	}

	.settings-group + .settings-group {
		border-top: 1px solid var(--chip-border);
		padding-top: 1.25rem;
	}

	.settings-group h3 {
		display: flex;
		align-items: center;
		gap: 0.45rem;
		margin: 0 0 0.85rem;
		color: var(--fg);
		font-size: var(--fs-md);
		font-weight: 600;
		letter-spacing: 0.02em;
	}

	.settings-group h3::before {
		content: '';
		flex: none;
		width: 3px;
		height: 0.95em;
		border-radius: var(--r-pill);
		background: var(--accent);
	}

	.settings-fields {
		display: grid;
		grid-template-columns: max-content minmax(0, 1fr);
		align-items: center;
		gap: 0.8rem 1rem;
	}

	/* 跟随系统时配色下面还有两行，标签对齐第一行。 */
	.picker-label {
		align-self: start;
		padding-top: 0.55rem;
	}

	.setting-stack {
		display: flex;
		flex-direction: column;
		gap: 0.35rem;
		min-width: 0;
	}

	.setting-hint {
		margin: 0;
		font-size: var(--fs-xs);
		line-height: 1.45;
		color: var(--muted);
	}

	/* 竖屏时条漫总是占满宽度，这个宽度只在横屏生效。 */
	.width {
		display: flex;
		align-items: center;
		gap: 0.6rem;
		font-variant-numeric: tabular-nums;
	}

	.width input[type='range'] {
		flex: 1;
		min-width: 0;
		accent-color: var(--accent);
	}

	@media (max-width: 599px) {
		.settings {
			padding-bottom: max(1rem, env(safe-area-inset-bottom));
		}
	}
</style>
