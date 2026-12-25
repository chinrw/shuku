<script lang="ts">
	import type { SourceReviewAction, SourceRole, SourceSite } from '#lib/api.ts';
	import {
		SOURCE_ROLES,
		SOURCE_SITES,
		buildAddSourceTarget,
		canRoleBePrimary
	} from '#lib/sources.ts';

	let {
		open = $bindable(false),
		busy,
		disabled,
		hasPending,
		resetEpoch,
		onpreview,
		onerror
	}: {
		open: boolean;
		busy: boolean;
		disabled: boolean;
		hasPending: boolean;
		resetEpoch: number;
		onpreview: (label: string, action: SourceReviewAction) => void;
		onerror: (message: string) => void;
	} = $props();

	let addUrl = $state('');
	let addSite = $state<SourceSite>('ehentai');
	let addExternalId = $state('');
	let addRole = $state<SourceRole>('unverified_lead');
	let addConfirm = $state(false);
	let addSetPrimary = $state(false);
	let addNote = $state('');

	let lastReset = 0;
	$effect(() => {
		if (resetEpoch === lastReset) return;
		lastReset = resetEpoch;
		addUrl = '';
		addExternalId = '';
		addRole = 'unverified_lead';
		addConfirm = false;
		addSetPrimary = false;
		addNote = '';
		open = false;
	});

	function onAddRoleChange() {
		if (addRole === 'unverified_lead') {
			addConfirm = false;
			addSetPrimary = false;
		} else if (!canRoleBePrimary(addRole)) {
			addSetPrimary = false;
		}
	}

	function handleAddSubmit(event: SubmitEvent) {
		event.preventDefault();
		const target = buildAddSourceTarget({
			url: addUrl,
			site: addSite,
			externalId: addExternalId
		});
		if ('error' in target) {
			onerror(target.error);
			return;
		}
		const confirmSelected = addRole !== 'unverified_lead' && addConfirm;
		const primarySelected = canRoleBePrimary(addRole) && addSetPrimary;
		const cleanNote = addNote.trim();
		const action: SourceReviewAction = {
			type: 'add_source',
			url_or_gid: target.value,
			role: addRole,
			status: confirmSelected ? 'confirmed' : 'unverified',
			set_primary: primarySelected,
			...(cleanNote ? { note: cleanNote } : {})
		};
		onpreview(`添加来源线索（${target.value}）`, action);
	}
</script>

<div class="add-wrap">
	<button
		type="button"
		class="btn xs"
		aria-expanded={open}
		disabled={disabled}
		onclick={() => (open = !open)}
	>
		{open ? '收起添加表单' : '添加来源线索'}
	</button>

	{#if open}
		<form class="add-form" onsubmit={handleAddSubmit}>
			<div class="form-grid">
				<label class="field wide">
					<span>来源 URL（优先使用，或留空改为填写站点与外部 ID）</span>
					<input
						class="input-box"
						type="text"
						inputmode="url"
						bind:value={addUrl}
						placeholder="https://e-hentai.org/g/123456/abcdef1234/"
						spellcheck="false"
						disabled={busy}
					/>
				</label>
				<label class="field">
					<span>站点</span>
					<select class="input-box" bind:value={addSite} disabled={busy}>
						{#each SOURCE_SITES as item (item.value)}
							<option value={item.value}>{item.label}</option>
						{/each}
					</select>
				</label>
				<label class="field">
					<span>外部 ID（如 GID / 条目 ID）</span>
					<input
						class="input-box"
						type="text"
						bind:value={addExternalId}
						placeholder="如 123456"
						spellcheck="false"
						disabled={busy}
					/>
				</label>
				<label class="field">
					<span>关系角色</span>
					<select
						class="input-box"
						bind:value={addRole}
						onchange={onAddRoleChange}
						disabled={busy}
					>
						{#each SOURCE_ROLES as item (item.value)}
							<option value={item.value}>{item.label}</option>
						{/each}
					</select>
				</label>
				<label class="field wide">
					<span>备注（可选，请勿包含 Cookie、凭据或绝对路径）</span>
					<input
						class="input-box"
						type="text"
						maxlength="500"
						bind:value={addNote}
						placeholder="如：核对页数与封面后确认"
						disabled={busy}
					/>
				</label>
			</div>

			{#if addRole !== 'unverified_lead'}
				<div class="add-checks">
					<label class="check-label">
						<input type="checkbox" bind:checked={addConfirm} disabled={busy} />
						直接标记为已确认
					</label>
					{#if canRoleBePrimary(addRole)}
						<label class="check-label">
							<input type="checkbox" bind:checked={addSetPrimary} disabled={busy} />
							同时设为当前主来源
						</label>
					{/if}
				</div>
			{/if}

			<div class="form-actions">
				<button
					type="submit"
					class="btn xs"
					class:primary={!hasPending}
					disabled={disabled || (!addUrl.trim() && !addExternalId.trim())}
				>
					预览添加
				</button>
				<button
					type="button"
					class="btn xs"
					disabled={busy}
					onclick={() => (open = false)}
				>
					取消
				</button>
			</div>
		</form>
	{/if}
</div>

<style>
	.add-wrap {
		display: grid;
		gap: 0.6rem;
		justify-items: start;
	}

	.add-form {
		width: 100%;
		display: grid;
		gap: 0.65rem;
		padding: 0.75rem;
		border: 1px solid var(--border);
		border-radius: 8px;
		background: var(--bg);
	}

	.form-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 11rem), 1fr));
		gap: 0.55rem;
	}

	.field {
		display: grid;
		gap: 0.25rem;
		min-width: 0;
	}

	.field.wide {
		grid-column: 1 / -1;
	}

	.field span {
		color: var(--muted);
		font-size: 0.78rem;
	}

	.add-checks {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem 1rem;
	}

	.check-label {
		display: inline-flex;
		align-items: center;
		gap: 0.4rem;
		font-size: 0.82rem;
		cursor: pointer;
	}

	.check-label input {
		accent-color: var(--accent);
	}

	.form-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.45rem;
	}
</style>
