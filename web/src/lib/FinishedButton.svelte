<script lang="ts">
	// “标记读完”按钮，已经读完时显示“已读完”，再点一下取消。书库的详情抽屉和阅读器的
	// 详情面板用，样式由父组件给（和旁边的按钮一致）。
	import { ApiError, type Progress } from '#lib/api.ts';
	import { markFinished } from '#lib/finished.svelte.ts';
	import Icon from '#lib/Icon.svelte';

	let {
		archive,
		progress,
		save = markFinished,
		class: cls = 'btn xs'
	}: {
		archive: number;
		progress: Progress | null;
		save?: typeof markFinished;
		class?: string;
	} = $props();

	let finished = $derived(progress?.finished ?? false);
	let busy = $state(false);
	let error = $state('');

	async function toggle() {
		if (busy) return;
		busy = true;
		error = '';
		try {
			await save(archive, !finished);
		} catch (cause) {
			error = cause instanceof ApiError ? cause.message : '网络错误';
		} finally {
			busy = false;
		}
	}
</script>

<button
	type="button"
	class="finished-button {cls}"
	class:on={finished}
	aria-pressed={finished}
	title={error ? `没有保存：${error}` : finished ? '读到过最后一页，点一下取消' : '不用读到最后一页也算读完'}
	disabled={busy}
	onclick={toggle}
>
	<span class="check-icon" aria-hidden="true"><Icon name="check" size={14} /></span>
	<span>{finished ? '已读完' : '标记读完'}</span>
</button>

<style>
	.finished-button {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
	}

	.check-icon {
		display: inline-flex;
		align-items: center;
		color: var(--muted);
	}

	.finished-button.on .check-icon {
		color: var(--link);
	}

	.finished-button.btn-reset .check-icon {
		color: currentColor;
	}

	.finished-button.btn.on {
		border-color: var(--accent);
		background: color-mix(in srgb, var(--accent) 12%, var(--surface));
		color: var(--fg);
	}

	.finished-button.btn-reset:disabled {
		color: var(--faint);
		cursor: default;
	}
</style>
