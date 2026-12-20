<script lang="ts">
	import { settings } from '#lib/settings.svelte.ts';
	import { themeGroups, type Scheme } from '#lib/themes.ts';

	// 阅读器的阅读设置和控制台的“这台设备”共用。选跟随系统时再分别选深色和浅色用哪一套，
	// 这样任何一个系列都能跟着系统切换。
	const prefs = settings();

	function choose(key: 'theme' | 'darkTheme' | 'lightTheme', value: string) {
		prefs[key] = value;
		prefs.save();
	}

	const schemes: [Scheme, 'darkTheme' | 'lightTheme', string][] = [
		['dark', 'darkTheme', '深色时用'],
		['light', 'lightTheme', '浅色时用']
	];
</script>

{#snippet options(scheme?: Scheme)}
	{#each themeGroups(scheme) as group (group.family)}
		{#if group.family}
			<optgroup label={group.family}>
				{#each group.themes as theme (theme.id)}<option value={theme.id}>{theme.label}</option>{/each}
			</optgroup>
		{:else}
			{#each group.themes as theme (theme.id)}<option value={theme.id}>{theme.label}</option>{/each}
		{/if}
	{/each}
{/snippet}

<div class="picker">
	<select
		class="input-box"
		value={prefs.theme}
		onchange={(event) => choose('theme', event.currentTarget.value)}
		aria-label="配色"
	>
		<option value="system">跟随系统</option>
		{@render options()}
	</select>
	{#if prefs.theme === 'system'}
		{#each schemes as [scheme, key, label] (scheme)}
			<label>
				<span>{label}</span>
				<select class="input-box" value={prefs[key]} onchange={(event) => choose(key, event.currentTarget.value)}>
					{@render options(scheme)}
				</select>
			</label>
		{/each}
	{/if}
</div>

<style>
	.picker {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 0.4rem;
	}

	label {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		max-width: 100%;
		color: var(--muted);
		font-size: 0.85rem;
	}

	/* 窄的时候缩下拉框，不把“深色时用”挤成一字一行。 */
	label span {
		flex: none;
	}

	select {
		width: auto;
		max-width: 100%;
		min-height: 2.15rem;
		padding: 0.3rem 0.5rem;
		background: var(--surface);
		color: var(--fg);
		font-size: 0.85rem;
	}
</style>
