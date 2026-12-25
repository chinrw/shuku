<script lang="ts">
	// 控制台设置页的“元数据来源”：文件名、ComicInfo、E-Hentai 和中文翻译、Bangumi、AniList 的选项。
	// 每个来源一张可折叠的卡片，全部改完一起保存。队列和候选在任务页（MetadataQueues）。
	// cookie 和令牌只写不读，输入框留空表示不改。
	import { onMount } from 'svelte';
	import {
		applyTagTranslation,
		metadataSettings,
		metadataStatus,
		saveMetadataSettings,
		updateTranslationDb,
		type CookieName,
		type MetadataPatch,
		type MetadataSettings,
		type MetadataStatus,
		type TranslationApplyResult
	} from '#lib/admin.ts';
	import { ApiError } from '#lib/api.ts';
	import { count } from '#lib/format.ts';
	import { namespaceClass } from '#lib/tags.ts';
	import {
		DEFAULT_TRANSLATION_URL,
		formatTranslationApplySummary,
		formatTranslationStatusLine,
		formatTranslationUpdateMessage,
		translationSettingsChanged,
		type TranslationConfig
	} from '#lib/translation.ts';
	import CardHead from './CardHead.svelte';
	import Check from './Check.svelte';
	import Setting from './Setting.svelte';

	let form = $state<MetadataSettings | null>(null);
	let savedForm = $state<MetadataSettings | null>(null);
	let savedTranslation = $state<TranslationConfig | null>(null);
	let status = $state<MetadataStatus | null>(null);
	let cookies = $state<Record<CookieName, string>>({
		ipb_member_id: '',
		ipb_pass_hash: '',
		star: '',
		igneous: ''
	});
	let token = $state('');
	let saving = $state(false);
	let updatingTranslation = $state(false);
	let applyingTranslation = $state(false);
	let translationPreview = $state<TranslationApplyResult | null>(null);
	let translationMessage = $state('');
	let translationError = $state('');
	let message = $state('');
	let error = $state('');

	let hasSecretInput = $derived(
		Object.values(cookies).some((value) => value.trim() !== '') || token.trim() !== ''
	);
	let dirty = $derived(
		form !== null &&
			savedForm !== null &&
			(JSON.stringify(form) !== JSON.stringify(savedForm) || hasSecretInput)
	);

	function cloneSettings(settings: MetadataSettings): MetadataSettings {
		return JSON.parse(JSON.stringify(settings)) as MetadataSettings;
	}

	function splitTag(raw: string): { ns: string; value: string; cls: string } {
		const idx = raw.indexOf(':');
		if (idx <= 0) return { ns: '', value: raw, cls: '' };
		const ns = raw.slice(0, idx);
		return { ns, value: raw.slice(idx + 1), cls: namespaceClass(ns) };
	}

	function resetUnsaved() {
		if (!savedForm) return;
		form = cloneSettings(savedForm);
		cookies = { ipb_member_id: '', ipb_pass_hash: '', star: '', igneous: '' };
		token = '';
		message = '';
		error = '';
	}

	const cookieFields: [CookieName, string][] = [
		['ipb_member_id', 'ipb_member_id'],
		['ipb_pass_hash', 'ipb_pass_hash'],
		['star', 'star（可选）'],
		['igneous', 'igneous（可选，ExHentai 用）']
	];
	type EhToggle = 'exhentai' | 'use_thumbnail' | 'search_gid' | 'japanese_title' | 'extra_tags' | 'expunged';
	const ehAdvanced: [EhToggle, string][] = [
		['exhentai', '在 ExHentai 上搜索'],
		['use_thumbnail', '先用封面图搜索'],
		['search_gid', '标题里有 [画廊 ID] 时先按 ID 搜索'],
		['japanese_title', '有日文标题时用日文标题'],
		['extra_tags', '另加上传者和发布时间标签'],
		['expunged', '也搜索已删除的画廊']
	];

	const REVIEW_HELP = '候选在任务页的队列里能看到数量，可通过 HTTP API 读取、改写后批准。';
	const onOff = (value: boolean) => (value ? '开' : '关');

	function describe(cause: unknown) {
		return cause instanceof ApiError ? cause.message : '网络错误';
	}

	/** 这里只用状态里的翻译表载入结果，保存后重读一次就够，不用轮询。 */
	async function refreshStatus() {
		status = await metadataStatus().catch(() => status);
	}

	onMount(() => {
		metadataSettings()
			.then((settings) => {
				form = settings;
				savedForm = cloneSettings(settings);
				savedTranslation = { ...settings.translation };
			})
			.catch((cause) => (error = `读取设置失败：${describe(cause)}`));
		refreshStatus();
	});

	/** Ensure any unsaved translation form edits are persisted before running update/apply. */
	async function ensureTranslationSaved(): Promise<boolean> {
		if (!form) return false;
		if (!translationSettingsChanged(form.translation, savedTranslation)) return true;
		const updated = await saveMetadataSettings({ translation: form.translation });
		form.translation = updated.translation;
		savedTranslation = { ...updated.translation };
		if (savedForm) savedForm = { ...savedForm, translation: { ...updated.translation } };
		return true;
	}

	async function runTranslationUpdate() {
		if (!form || saving || updatingTranslation || applyingTranslation) return;
		updatingTranslation = true;
		translationMessage = '';
		translationError = '';
		translationPreview = null;
		try {
			await ensureTranslationSaved();
			const result = await updateTranslationDb();
			translationMessage = formatTranslationUpdateMessage(result);
			await refreshStatus();
		} catch (cause) {
			translationError = `更新翻译库失败：${describe(cause)}`;
			await refreshStatus();
		} finally {
			updatingTranslation = false;
		}
	}

	async function previewTagTranslation() {
		if (!form || saving || updatingTranslation || applyingTranslation) return;
		applyingTranslation = true;
		translationMessage = '';
		translationError = '';
		translationPreview = null;
		try {
			await ensureTranslationSaved();
			const result = await applyTagTranslation(true);
			if (result.tags_matched === 0) {
				translationMessage = formatTranslationApplySummary(result);
			} else {
				translationPreview = result;
			}
		} catch (cause) {
			translationError = `预览存量标签翻译失败：${describe(cause)}`;
		} finally {
			applyingTranslation = false;
		}
	}

	async function confirmApplyTagTranslation() {
		if (!form || saving || updatingTranslation || applyingTranslation) return;
		applyingTranslation = true;
		translationMessage = '';
		translationError = '';
		try {
			const result = await applyTagTranslation(false);
			translationPreview = null;
			translationMessage = formatTranslationApplySummary(result);
			await refreshStatus();
		} catch (cause) {
			translationError = `翻译存量标签失败：${describe(cause)}`;
		} finally {
			applyingTranslation = false;
		}
	}

	function validateNumericFields(current: MetadataSettings): string | null {
		const checks: [unknown, number, number, string][] = [
			[current.ehentai.request_interval_secs, 2, 300, 'E-Hentai 每次请求间隔（秒）'],
			[current.ehentai.quota_window_minutes, 1, 10080, 'E-Hentai 配额时间窗口（分钟）'],
			[current.ehentai.quota_max_books, 0, 10000, 'E-Hentai 窗口内最多刮削（本）'],
			[current.bangumi.tag_limit, 0, 100, 'Bangumi 最多加几个用户标签'],
			[current.anilist.min_tag_rank, 0, 100, 'AniList 标签的最低相关度']
		];
		for (const [value, min, max, label] of checks) {
			if (typeof value !== 'number' || !Number.isInteger(value) || value < min || value > max) {
				return `${label}必须是 ${min} 到 ${max} 之间的整数`;
			}
		}
		return null;
	}

	/** 单独清除一个 cookie 或 Bangumi 令牌，不提交其他未保存更改，也不清空其他输入框。 */
	async function clearSecret(target: CookieName | 'token') {
		if (!form || saving) return;
		saving = true;
		message = '';
		error = '';
		const patch: MetadataPatch =
			target === 'token'
				? { bangumi: { token: '' } }
				: { ehentai: { cookies: { [target]: '' } } };
		try {
			const updated = await saveMetadataSettings(patch);
			if (target === 'token') {
				form.bangumi.token_set = updated.bangumi.token_set;
				if (savedForm) savedForm.bangumi.token_set = updated.bangumi.token_set;
				token = '';
			} else {
				form.ehentai.cookies_set = { ...updated.ehentai.cookies_set };
				if (savedForm) savedForm.ehentai.cookies_set = { ...updated.ehentai.cookies_set };
				cookies[target] = '';
			}
			message = '已清除';
			await refreshStatus();
		} catch (cause) {
			error = `没有清除：${describe(cause)}`;
		} finally {
			saving = false;
		}
	}

	async function save() {
		if (!form || saving) return;
		const invalid = validateNumericFields(form);
		if (invalid) {
			error = invalid;
			return;
		}
		saving = true;
		message = '';
		error = '';
		const { cookies_set: _, ...ehentai } = form.ehentai;
		const { token_set: __, ...bangumi } = form.bangumi;
		const typed = Object.fromEntries(
			Object.entries(cookies).filter(([, value]) => value.trim() !== '')
		) as Partial<Record<CookieName, string>>;
		const newToken = token.trim() || undefined;
		try {
			form = await saveMetadataSettings({
				replace_title: form.replace_title,
				filename: form.filename,
				comicinfo: form.comicinfo,
				ehentai: { ...ehentai, cookies: typed },
				translation: form.translation,
				bangumi: newToken === undefined ? bangumi : { ...bangumi, token: newToken },
				anilist: form.anilist
			});
			savedForm = cloneSettings(form);
			savedTranslation = { ...form.translation };
			cookies = { ipb_member_id: '', ipb_pass_hash: '', star: '', igneous: '' };
			token = '';
			message = '已保存';
			await refreshStatus();
		} catch (cause) {
			error = `没有保存：${describe(cause)}`;
		} finally {
			saving = false;
		}
	}
</script>

{#snippet tagChip(raw: string)}
	{@const part = splitTag(raw)}
	<span class="tag-chip">
		{#if part.ns}<span class="tag-ns {part.cls}">{part.ns}:</span>{/if}<span class="tag-val {part.cls}">{part.value}</span>
	</span>
{/snippet}

<section class="adm-card">
	<CardHead
		title="元数据来源"
		sub="所有设备共用"
		help="代替 LRR 的文件名解析、ComicInfo、E-Hentai 和 ETagCN 插件，另有给按卷出版的漫画用的 Bangumi 和 AniList。只给扫描新加入的书自动运行，从 LRR 迁移来的书不动；详情页的“获取元数据”可以对单本手动运行。和 LRR 一样只加标签，不删已有的；来源和简介只在书还没有时写入。同人志和普通漫画各跑一个实例，这里的开关各配各的。"
	/>
	{#if form}
		<Check
			bind:checked={form.replace_title}
			label="用找到的标题替换原标题"
			help="对应 LRR 的“允许插件替换标题”。Bangumi 和 AniList 查的是系列，不给标题。"
		/>

		<details class="adm-source">
			<summary>
				<span class="name">文件名</span>
				<span class="adm-state" class:running={form.filename.auto}>自动 {onOff(form.filename.auto)}</span>
			</summary>
			<Check bind:checked={form.filename.auto} label="新书自动运行" />
			<details class="adm-advanced">
				<summary>高级</summary>
				<Check bind:checked={form.filename.trailing_tags} label={'末尾的 {a, b} 当作标签'} />
				<Check
					bind:checked={form.filename.keep_all_captures}
					label="其他括号里的内容放进 parsed: 命名空间"
				/>
				<Setting
					label="正则"
					id="filename-regex"
					help="Rust 语法，命名分组决定命名空间；留空用默认的同人志格式。"
				>
					<input
						id="filename-regex"
						class="adm-input adm-mono full-input"
						bind:value={form.filename.regex}
						placeholder="默认"
						spellcheck="false"
					/>
				</Setting>
			</details>
		</details>

		<details class="adm-source">
			<summary>
				<span class="name">ComicInfo.xml</span>
				<span class="adm-state" class:running={form.comicinfo.auto}>自动 {onOff(form.comicinfo.auto)}</span>
			</summary>
			<Check bind:checked={form.comicinfo.auto} label="新书自动运行" />
		</details>

		<details class="adm-source">
			<summary>
				<span class="name">E-Hentai</span>
				<span class="adm-state" class:running={form.ehentai.auto}>自动 {onOff(form.ehentai.auto)}</span>
				<span class="summary-meta adm-sub">
					<span>先放候选 {onOff(form.ehentai.review)}</span>
					<span>· 每次间隔 {form.ehentai.request_interval_secs} 秒</span>
					<span
						>· {form.ehentai.quota_max_books > 0
							? `${form.ehentai.quota_max_books} 本/${form.ehentai.quota_window_minutes} 分钟`
							: '不限本数'}</span
					>
				</span>
			</summary>
			<Check
				bind:checked={form.ehentai.auto}
				label="新书放进后台队列"
				help="按单本画廊查（优先用来源地址或 source: 标签里的画廊链接，其次按画廊 ID、封面图或标题），加标签和来源地址，打开“用找到的标题替换原标题”时也会改标题。每次 HTTP 请求（含同一本书的多步搜索）都按下方间隔限速，达到时间窗口配额上限后后台队列会自动等待恢复。"
			/>
			<Check
				bind:checked={form.ehentai.review}
				label="查到的先放进候选，确认后才写入"
				help={REVIEW_HELP}
			/>
			<h4>账号</h4>
			<div class="cookies">
				{#each cookieFields as [name, label] (name)}
					<label class="field">
						<span class="adm-label"
							>{label} · {form.ehentai.cookies_set[name] ? '已设置，留空不改' : '未设置'}</span
						>
						<span class="cookie">
							<input class="adm-input" type="password" autocomplete="off" bind:value={cookies[name]} />
							{#if form.ehentai.cookies_set[name]}
								<button type="button" class="adm-button sm" disabled={saving} onclick={() => clearSecret(name)}>清除</button>
							{/if}
						</span>
					</label>
				{/each}
			</div>
			<h4>限速与配额</h4>
			<div class="limits">
				<Setting
					label="每次请求间隔（秒）"
					id="eh-request-interval"
					help="每次向 E-Hentai/ExHentai 发 HTTP 请求之间的最小间隔（2 到 300 秒，包含同一本书的封面/标题/API 多步请求），实际会叠加少量随机抖动。建议 ExHentai 保持 10 秒以上。"
				>
					<input
						id="eh-request-interval"
						class="adm-input num-input"
						type="number"
						min="2"
						max="300"
						bind:value={form.ehentai.request_interval_secs}
					/>
				</Setting>
				<Setting
					label="配额时间窗口（分钟）"
					id="eh-quota-window"
					help="滑动统计窗口长度（1 到 10080 分钟）。例如 60 表示最近 1 小时，1440 表示最近 24 小时。"
				>
					<input
						id="eh-quota-window"
						class="adm-input num-input"
						type="number"
						min="1"
						max="10080"
						bind:value={form.ehentai.quota_window_minutes}
					/>
				</Setting>
				<Setting
					label="窗口内最多刮削（本）"
					id="eh-quota-max"
					help="上方时间窗口内最多允许刮削多少本（0 到 10000，0 表示不限制）。计数会持久化保存，重启不清空；达到上限后后台队列会自动等待释放。"
				>
					<input
						id="eh-quota-max"
						class="adm-input num-input"
						type="number"
						min="0"
						max="10000"
						bind:value={form.ehentai.quota_max_books}
					/>
				</Setting>
			</div>
			<details class="adm-advanced">
				<summary>高级</summary>
				{#each ehAdvanced as [key, label] (key)}
					<Check bind:checked={form.ehentai[key]} {label} />
				{/each}
				<Setting label="搜索限定语言" id="eh-language" help="例如 chinese，留空不限。">
					<input id="eh-language" class="adm-input" bind:value={form.ehentai.language} spellcheck="false" />
				</Setting>
			</details>
		</details>

		<details class="adm-source">
			<summary>
				<span class="name">标签中文翻译</span>
				<span class="adm-state" class:running={form.translation.enabled}>{onOff(form.translation.enabled)}</span>
				<span class="summary-meta adm-sub"
					><span>自动更新 {onOff(form.translation.auto_update)}</span>{#if status?.translation.entries != null}<span
							>{' · '}{count(status.translation.entries)} 条</span
						>{/if}</span
				>
			</summary>
			<Check
				bind:checked={form.translation.enabled}
				label="标签用 EhTagTranslation 译成中文"
				help="开启后，扫描或手动应用文件名、ComicInfo.xml 和 E-Hentai 元数据时会自动翻译 E-Hentai 标签，也可一键批量翻译库内已有存量标签。"
			/>
			<Setting
				label="翻译库地址"
				id="translation-url"
				help="仅允许公网 HTTPS 地址，默认指向 EhTagTranslation 官方最新 Release 的 db.text.json；留空则仅使用数据目录内的本地文件。"
			>
				<input
					id="translation-url"
					class="adm-input adm-mono full-input"
					bind:value={form.translation.url}
					placeholder={DEFAULT_TRANSLATION_URL}
					spellcheck="false"
				/>
			</Setting>
			<Check
				bind:checked={form.translation.auto_update}
				label="后台每 24 小时自动检查更新"
				help="开启翻译且填写了远程地址时，服务端在 db.text.json 缺失或超过 24 小时后自动拉取、校验并原子替换。"
			/>
			{#if status?.translation}
				{@const statusLine = formatTranslationStatusLine(status.translation)}
				{#if statusLine}
					<p class="adm-note">{statusLine}</p>
				{/if}
				{#if status.translation.enabled && status.translation.error}
					<p class="bad">{status.translation.error}</p>
				{/if}
				{#if status.translation.last_update_error}
					<p class="bad">最近远程更新失败：{status.translation.last_update_error}</p>
				{/if}
			{/if}
			<div class="adm-actions">
				<button
					type="button"
					class="adm-button"
					disabled={saving || updatingTranslation || applyingTranslation || !form.translation.url.trim()}
					onclick={runTranslationUpdate}
					>{updatingTranslation ? '更新翻译库中…' : '立即更新翻译库'}</button
				>
				<button
					type="button"
					class="adm-button"
					disabled={saving || updatingTranslation || applyingTranslation || !form.translation.enabled}
					onclick={previewTagTranslation}
					>{applyingTranslation && !translationPreview ? '扫描存量标签中…' : '翻译存量标签'}</button
				>
			</div>
			{#if translationMessage}<p class="adm-note" role="status">{translationMessage}</p>{/if}
			{#if translationError}<p class="bad" role="alert">{translationError}</p>{/if}
			{#if translationPreview}
				<div class="translation-preview">
					<div class="preview-head">
						<p class="preview-summary">
							{formatTranslationApplySummary(translationPreview)}
							<strong class="warn-inline">写入后不能撤销。</strong>
						</p>
						{#if translationPreview.sample.length > 0}
							<span class="adm-sub">
								{#if translationPreview.tags_matched > translationPreview.sample.length}
									示例前 {count(translationPreview.sample.length)} 条（共 {count(
										translationPreview.tags_matched
									)} 个）
								{:else}
									全部 {count(translationPreview.sample.length)} 条
								{/if}
							</span>
						{/if}
					</div>
					{#if translationPreview.sample.length > 0}
						<div class="preview-scroll">
							<table class="adm-table preview-table">
								<thead>
									<tr><th>原标签</th><th>目标标签</th><th class="num">本数</th></tr>
								</thead>
								<tbody>
									{#each translationPreview.sample as item (item.from)}
										<tr>
											<td>{@render tagChip(item.from)}</td>
											<td>{@render tagChip(item.to)}</td>
											<td class="num">{count(item.count)}</td>
										</tr>
									{/each}
								</tbody>
							</table>
						</div>
					{/if}
					<div class="adm-actions">
						<button
							type="button"
							class="adm-button primary"
							disabled={applyingTranslation}
							onclick={confirmApplyTagTranslation}
							>{applyingTranslation
								? '翻译写入中…'
								: `写入 ${count(translationPreview.tags_matched)} 个标签`}</button
						>
						<button
							type="button"
							class="adm-button"
							disabled={applyingTranslation}
							onclick={() => (translationPreview = null)}>取消</button
						>
					</div>
				</div>
			{/if}
		</details>

		<details class="adm-source">
			<summary>
				<span class="name">Bangumi</span>
				<span class="adm-state" class:running={form.bangumi.auto}>自动 {onOff(form.bangumi.auto)}</span>
				<span class="summary-meta adm-sub"><span>先放候选 {onOff(form.bangumi.review)}</span></span>
			</summary>
			<Check
				bind:checked={form.bangumi.auto}
				label="新书放进后台队列"
				help="按系列查（用 series 标签，没有时用去掉卷号的标题），加作者、出版社、连载杂志、简介和用户标签，不改标题。每本之间隔 1 秒。"
			/>
			<Check
				bind:checked={form.bangumi.review}
				label="查到的先放进候选，确认后才写入"
				help={REVIEW_HELP}
			/>
			<h4>账号</h4>
			<label class="field">
				<span class="adm-label"
					>访问令牌（可选，查 NSFW 条目要它）· {form.bangumi.token_set ? '已设置，留空不改' : '未设置'}</span
				>
				<span class="cookie">
					<input class="adm-input" type="password" autocomplete="off" bind:value={token} />
					{#if form.bangumi.token_set}
						<button type="button" class="adm-button sm" disabled={saving} onclick={() => clearSecret('token')}>清除</button>
					{/if}
				</span>
			</label>
			<details class="adm-advanced">
				<summary>高级</summary>
				<Check bind:checked={form.bangumi.prefer_chinese} label="系列名用中文名" />
				<Setting label="最多加几个用户标签" id="bangumi-tags">
					<input
						id="bangumi-tags"
						class="adm-input num-input"
						type="number"
						min="0"
						max="100"
						bind:value={form.bangumi.tag_limit}
					/>
				</Setting>
			</details>
		</details>

		<details class="adm-source">
			<summary>
				<span class="name">AniList</span>
				<span class="adm-state" class:running={form.anilist.auto}>自动 {onOff(form.anilist.auto)}</span>
				<span class="summary-meta adm-sub"><span>先放候选 {onOff(form.anilist.review)}</span></span>
			</summary>
			<Check
				bind:checked={form.anilist.auto}
				label="新书放进后台队列"
				help="按系列查，加作者、类型、标签和简介，不改标题。条目以英文和罗马字为主，中文书名多半搜不到。每本之间隔 2 秒。"
			/>
			<Check
				bind:checked={form.anilist.review}
				label="查到的先放进候选，确认后才写入"
				help={REVIEW_HELP}
			/>
			<details class="adm-advanced">
				<summary>高级</summary>
				<Setting label="系列名用">
					<div class="adm-tabs" role="group" aria-label="系列名用">
						{#each [['native', '原名'], ['romaji', '罗马字'], ['english', '英文']] as [key, label] (key)}
							<button
								class="adm-tab"
								aria-pressed={form.anilist.title === key}
								onclick={() => form && (form.anilist.title = key as MetadataSettings['anilist']['title'])}
								>{label}</button
							>
						{/each}
					</div>
				</Setting>
				<Check bind:checked={form.anilist.native_names} label="作者名用原文写法" />
				<Check bind:checked={form.anilist.spoilers} label="也要剧透标签" />
				<Setting label="标签的最低相关度" id="anilist-rank" help="0 到 100，AniList 给每个标签的相关度打分。">
					<input
						id="anilist-rank"
						class="adm-input num-input"
						type="number"
						min="0"
						max="100"
						bind:value={form.anilist.min_tag_rank}
					/>
				</Setting>
			</details>
		</details>

		{#if error}<p class="bad" role="alert">{error}</p>{/if}

		<div class="save-bar" class:dirty>
			<div class="save-status">
				{#if dirty}
					<span class="save-hint">有未保存的更改</span>
				{:else if message}
					<span class="adm-note" role="status">{message}</span>
				{/if}
			</div>
			<div class="save-actions">
				{#if dirty}
					<button type="button" class="adm-button sm" disabled={saving} onclick={resetUnsaved}>放弃更改</button>
				{/if}
				<button class="adm-button primary" disabled={saving} onclick={() => save()}
					>{saving ? '保存中…' : '保存'}</button
				>
			</div>
		</div>
	{:else if error}
		<p class="bad" role="alert">{error}</p>
	{/if}
</section>

<style>
	h4 {
		margin: 0.5rem 0 0;
		color: var(--muted);
		font-size: var(--fs-xs);
		font-weight: 600;
	}

	.summary-meta {
		display: inline-flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.1rem 0.35rem;
		line-height: 1.4;
	}

	.summary-meta span {
		white-space: nowrap;
	}

	.field {
		display: grid;
		gap: 0.3rem;
		min-width: 0;
	}

	.cookies {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 16rem), 1fr));
		gap: 0.6rem;
	}

	.limits {
		display: flex;
		flex-direction: column;
	}

	.cookie {
		display: flex;
		align-items: center;
		gap: 0.4rem;
		min-width: 0;
	}

	.cookie input {
		flex: 1;
		min-width: 0;
	}

	.full-input {
		max-width: 100%;
	}

	.num-input {
		max-width: 9rem;
	}

	.bad {
		margin: 0;
		color: var(--danger);
		font-size: var(--fs-xs);
	}

	.translation-preview {
		display: flex;
		flex-direction: column;
		gap: 0.55rem;
		padding: 0.75rem;
		border: 1px solid var(--border);
		border-radius: var(--r-md);
		background: var(--sunken);
	}

	.preview-head {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: 0.3rem 0.75rem;
	}

	.preview-summary {
		margin: 0;
		color: var(--fg);
		font-size: var(--fs-xs);
		line-height: 1.5;
	}

	.warn-inline {
		color: var(--danger);
		font-weight: 600;
	}

	.preview-scroll {
		max-height: 16rem;
		overflow: auto;
		border: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
		border-radius: var(--r-sm);
		background: var(--surface);
	}

	.preview-scroll thead th {
		position: sticky;
		top: 0;
		z-index: 1;
		background: var(--surface);
		border-bottom: 1px solid var(--border);
	}

	.preview-table td {
		vertical-align: middle;
	}

	.tag-chip {
		display: inline-flex;
		align-items: baseline;
		max-width: 100%;
		padding: 0.1rem 0.45rem;
		border-radius: var(--r-xs);
		background: var(--chip);
		color: var(--fg);
		font-size: var(--fs-xs);
		line-height: 1.45;
		overflow-wrap: break-word;
	}

	.tag-ns {
		color: color-mix(in srgb, var(--fg) 78%, var(--muted));
		margin-right: 0.05rem;
	}

	.tag-val {
		color: var(--fg);
	}

	.save-bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 0.75rem;
		padding-top: 0.65rem;
		border-top: 1px solid var(--border);
	}

	.save-bar.dirty {
		position: sticky;
		bottom: 0;
		z-index: 5;
		margin: 0.25rem -1.1rem -1rem;
		padding: 0.7rem 1.1rem;
		padding-bottom: max(0.7rem, env(safe-area-inset-bottom));
		border-top: 1px solid var(--chip-border);
		border-radius: 0 0 var(--r-md) var(--r-md);
		background: var(--raised);
		box-shadow: 0 -4px 16px rgb(0 0 0 / 0.16);
	}

	.save-status {
		display: flex;
		align-items: center;
		min-width: 0;
	}

	.save-hint {
		color: var(--fg);
		font-size: var(--fs-sm);
		font-weight: 500;
	}

	.save-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem;
		margin-left: auto;
	}

	@media (max-width: 600px) {
		.summary-meta {
			flex-basis: 100%;
			padding-left: 1.05rem;
		}
	}
</style>
