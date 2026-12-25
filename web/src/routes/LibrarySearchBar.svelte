<script lang="ts">
	import { onDestroy } from 'svelte';
	import { suggestTags, type TagCount } from '#lib/api.ts';
	import Icon from '#lib/Icon.svelte';
	import {
		completeTerm,
		completeWord,
		lastTerm,
		lastWord,
		stripTrailingSeparator
	} from '#lib/query.ts';
	import { namespaceClass } from '#lib/tags.ts';

	let {
		query = $bindable(''),
		onsubmit
	}: {
		query: string;
		onsubmit: (cleanedQuery: string) => void;
	} = $props();

	// 搜索框补全：停止输入一小会儿后按最后一个词条查标签，新请求发出时取消旧请求。
	// 整个词条查不到、里面又有空格时，像 LRR 一样改按空格后面的最后一个词查，
	// 选中后把那个空格换成逗号（`byWord`）。
	const SUGGEST_DELAY = 120;
	let suggestions = $state<TagCount[]>([]);
	let byWord = false;
	let active = $state(-1);
	let suggestTimer: ReturnType<typeof setTimeout> | undefined;
	let suggestAbort: AbortController | undefined;

	onDestroy(() => {
		clearTimeout(suggestTimer);
		suggestAbort?.abort();
	});

	function splitTag(tag: string) {
		const colon = tag.indexOf(':');
		return colon < 0
			? { namespace: '', value: tag }
			: { namespace: tag.slice(0, colon), value: tag.slice(colon + 1) };
	}

	function closeSuggestions() {
		clearTimeout(suggestTimer);
		suggestAbort?.abort();
		suggestions = [];
		active = -1;
	}

	function submit(event: SubmitEvent) {
		event.preventDefault();
		closeSuggestions();
		// 补全会在末尾留一个逗号，提交时去掉，地址栏和状态行里不显示；转义的逗号属于词条，要保留。
		onsubmit(stripTrailingSeparator(query));
	}

	function onInput() {
		closeSuggestions();
		const term = lastTerm(query);
		if (term.done || term.text === '') return;
		const abort = new AbortController();
		suggestAbort = abort;
		suggestTimer = setTimeout(async () => {
			try {
				let found = await suggestTags(term.text, abort.signal);
				const word = lastWord(query);
				byWord = found.length === 0 && word !== null;
				if (byWord && word) found = await suggestTags(word.text, abort.signal);
				suggestions = found;
			} catch (error) {
				// 补全失败不影响搜索本身，被新输入取消的请求也走这里。
				if (!abort.signal.aborted) console.warn('标签补全失败', error);
			}
		}, SUGGEST_DELAY);
	}

	function pick(tag: string) {
		query = byWord ? completeWord(query, tag) : completeTerm(query, tag);
		closeSuggestions();
	}

	function onKeydown(event: KeyboardEvent) {
		// 输入法组字期间方向键和回车是给候选窗的，不能拦下来选标签。
		// Safari 在确认组字的那次 keydown 上 isComposing 为 false，只能靠 keyCode 229 认出。
		if (event.isComposing || event.keyCode === 229) return;
		if (suggestions.length === 0) return;
		if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			event.preventDefault();
			// -1 表示没有选中，上下键在“没有选中”和各个候选之间循环。
			const slots = suggestions.length + 1;
			const step = event.key === 'ArrowDown' ? 1 : -1;
			active = ((active + 1 + step + slots) % slots) - 1;
		} else if (event.key === 'Enter' && active >= 0) {
			event.preventDefault();
			pick(suggestions[active].tag);
		} else if (event.key === 'Escape') {
			closeSuggestions();
		}
	}
</script>

<form class="search" onsubmit={submit} role="search">
	<Icon name="search" size={16} />
	<input
		type="search"
		bind:value={query}
		oninput={onInput}
		onkeydown={onKeydown}
		onblur={closeSuggestions}
		placeholder="标题或标签，如 artist:名字，-排除"
		enterkeyhint="search"
		autocapitalize="off"
		autocomplete="off"
		spellcheck="false"
		role="combobox"
		aria-autocomplete="list"
		aria-controls="tag-suggestions"
		aria-expanded={suggestions.length > 0}
		aria-activedescendant={active >= 0 ? `suggestion-${active}` : undefined}
	/>
	{#if suggestions.length > 0}
		<ul id="tag-suggestions" class="suggestions popover-box" role="listbox">
			{#each suggestions as suggestion, index (suggestion.tag)}
				{@const tag = splitTag(suggestion.tag)}
				<!-- 按下时阻止默认动作，输入框不失焦，列表不会先关掉；松开后的 click 才选中。
				     原来在 pointerdown 里就选中并关掉列表，手机上随后的 click 会落到列表下面的元素上。 -->
				<!-- 键盘在输入框里用上下键和回车选，见 onKeydown。 -->
				<!-- svelte-ignore a11y_click_events_have_key_events -->
				<li
					id="suggestion-{index}"
					class="wrap-any"
					role="option"
					aria-selected={index === active}
					class:active={index === active}
					onpointerdown={(event) => event.preventDefault()}
					onmousedown={(event) => event.preventDefault()}
					onclick={() => pick(suggestion.tag)}
				>
					<span>
						{#if tag.namespace}<span class="ns {namespaceClass(tag.namespace)}"
								>{tag.namespace}:</span
							>{/if}{tag.value}
					</span>
					<span class="count tabular">{suggestion.count}</span>
				</li>
			{/each}
		</ul>
	{/if}
</form>

<style>
	.search {
		position: relative;
		flex: 1 1 0;
		display: flex;
		align-items: center;
		gap: 0.4rem;
		min-width: 0;
		max-width: 44rem;
		height: 2.25rem;
		padding: 0 0.7rem;
		border: 1px solid var(--border);
		border-radius: var(--r-sm);
		background: var(--surface);
		color: var(--muted);
	}

	.search:focus-within {
		border-color: var(--accent);
		box-shadow: 0 0 0 1px var(--accent);
	}

	.search input {
		flex: 1;
		min-width: 0;
		border: none;
		outline: none;
		background: transparent;
		color: var(--fg);
	}

	.search input:focus-visible {
		outline: none;
	}

	@media (max-width: 599px) {
		.search {
			max-width: none;
			padding: 0 0.55rem;
		}
	}

	@media (max-width: 359px) {
		.search {
			order: 3;
			flex: 1 0 100%;
		}
	}

	.suggestions {
		position: absolute;
		top: calc(100% + 4px);
		left: 0;
		right: 0;
		z-index: 3;
		margin: 0;
		padding: 0.25rem 0;
		list-style: none;
		color: var(--fg);
	}

	.suggestions li {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem;
		padding: 0.35rem 0.7rem;
		cursor: pointer;
	}

	@media (pointer: coarse) {
		.suggestions li {
			min-height: 2.5rem;
			padding: 0.5rem 0.75rem;
		}
	}

	.suggestions li.active,
	.suggestions li:hover {
		background: var(--chip);
	}

	.suggestions .ns:not([class*='ns-']) {
		color: var(--muted);
	}

	.count {
		flex: none;
		color: var(--muted);
		font-size: var(--fs-xs);
	}
</style>
