<script lang="ts">
	import {
		scanSettings,
		serverSettings,
		updateScanSettings,
		updateServerSettings,
		type ScanSettings,
		type ServerSettings
	} from '#lib/admin.ts';
	import type { UpscaleMode } from '#lib/api.ts';
	import { clearRememberedUpscale } from '#lib/load.ts';
	import { adminStatus } from '#lib/adminStatus.svelte.ts';
	import { page } from '$app/state';
	import { scrollCue } from '../scrollCue.ts';
	import CardHead from './CardHead.svelte';
	import MetadataSettings from './MetadataSettings.svelte';
	import Setting from './Setting.svelte';
	import TokenSettings from './TokenSettings.svelte';
	import ThemePicker from '#lib/ThemePicker.svelte';
	import {
		MOTIONS,
		settings,
		TURN_GESTURES,
		type Direction,
		type LibraryView,
		type ReaderMode,
		type TurnDirection
	} from '#lib/settings.svelte.ts';

	const prefs = settings();

	// 设置按用途分成几页，地址里的 #分区 决定显示哪一页，可以直接链接。
	const sections = [
		['scan', '扫描'],
		['metadata', '元数据来源'],
		['display', '阅读与显示'],
		['access', '网络与安全'],
		['about', '关于']
	] as const;
	type Section = (typeof sections)[number][0];
	let section = $derived<Section>(
		sections.find(([key]) => `#${key}` === page.url.hash)?.[0] ?? 'scan'
	);
	let server = $derived(adminStatus.current?.server);
	let upscaleStatus = $derived(adminStatus.current?.upscale);

	let scan = $state<ScanSettings | null>(null);
	let general = $state<ServerSettings | null>(null);
	let activeUpscaleMode = $derived<UpscaleMode>(
		upscaleStatus?.mode ?? general?.upscale_mode ?? 'gpu'
	);

	const upscaleModes: readonly [UpscaleMode, string][] = [
		['gpu', '仅 GPU'],
		['cpu', '仅 CPU'],
		['hybrid', 'GPU + CPU 混合']
	];

	function upscaleModeDisabled(mode: UpscaleMode): boolean {
		if (saving || !upscaleStatus?.enabled) return true;
		if (mode === 'gpu') return !upscaleStatus.gpu_available;
		if (mode === 'cpu') return !upscaleStatus.cpu_available;
		return !(upscaleStatus.gpu_available && upscaleStatus.cpu_available);
	}
	// 逗号分隔的输入框，保存时再拆成列表。
	let skipText = $state('');
	let hostsText = $state('');
	let nameText = $state('');
	let upscaleCacheMaxMb = $state<number | null>(2048);
	let saving = $state(false);
	let loadError = $state<string | null>(null);
	let saveError = $state<string | null>(null);

	const message = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));
	const split = (text: string) =>
		text
			.split(/[,，]/)
			.map((item) => item.trim())
			.filter(Boolean);

	$effect(() => {
		scanSettings()
			.then((loaded) => {
				scan = loaded;
				skipText = loaded.extra_skip.join(', ');
			})
			.catch((cause) => (loadError = message(cause)));
		serverSettings()
			.then((loaded) => {
				general = loaded;
				hostsText = loaded.allowed_hosts.join(', ');
				nameText = loaded.name;
				upscaleCacheMaxMb = loaded.upscale_cache_max_mb;
			})
			.catch((cause) => (loadError = message(cause)));
	});

	// 立即保存；失败时保留原值并显示原因。
	async function save(action: () => Promise<void>) {
		if (saving) return;
		saving = true;
		saveError = null;
		try {
			await action();
		} catch (cause) {
			saveError = message(cause);
		} finally {
			saving = false;
		}
	}

	const changeScan = (patch: Partial<ScanSettings>) =>
		save(async () => {
			scan = await updateScanSettings(patch);
			skipText = scan.extra_skip.join(', ');
		});
	const changeGeneral = (patch: Partial<ServerSettings>) =>
		save(async () => {
			general = await updateServerSettings(patch);
			hostsText = general.allowed_hosts.join(', ');
			nameText = general.name;
			upscaleCacheMaxMb = general.upscale_cache_max_mb;
			if (patch.upscale_mode !== undefined) {
				clearRememberedUpscale();
				await adminStatus.refresh();
			}
		});

	// 定时扫描是文件监视的后备，默认不开，间隔都比较长。
	const intervals: [number, string][] = [
		[0, '不定时'],
		[24, '每天'],
		[72, '每 3 天'],
		[168, '每周'],
		[720, '每 30 天']
	];

	function set<K extends 'view' | 'mode' | 'direction' | 'turnDirection' | 'splitWide' | 'spread' | 'motion'>(
		key: K,
		value: (typeof prefs)[K]
	) {
		prefs[key] = value;
		prefs.save();
	}

	const yesNo: [boolean, string][] = [
		[true, '开'],
		[false, '关']
	];
	const autoOff: [boolean, string][] = [
		[true, '自动'],
		[false, '关']
	];
	const views: [LibraryView, string][] = [
		['grid', '封面'],
		['list', '列表']
	];
	const modes: [ReaderMode, string][] = [
		['paged', '翻页'],
		['scroll', '滚动']
	];
	const directions: [Direction, string][] = [
		['rtl', '从右往左（日漫）'],
		['ltr', '从左往右（国漫/美漫）']
	];
	const turnDirections: [TurnDirection, string][] = [
		['follow', '跟随书本'],
		...TURN_GESTURES
	];
</script>

{#snippet choices<T>(
	label: string,
	options: readonly (readonly [T, string])[],
	current: T,
	pick: (value: T) => void,
	disabled = false
)}
	<div class="adm-tabs" role="group" aria-label={label}>
		{#each options as [value, text] (value)}
			<button class="adm-tab" aria-pressed={current === value} {disabled} onclick={() => pick(value)}>
				{text}
			</button>
		{/each}
	</div>
{/snippet}

<div class="adm-head">
	<h1>设置</h1>
</div>

<nav class="adm-subtabs sections" aria-label="设置分区" use:scrollCue={section}>
	{#each sections as [key, label] (key)}
		<a class="adm-subtab" href="#{key}" data-sveltekit-replacestate aria-current={section === key ? 'page' : undefined}>{label}</a>
	{/each}
</nav>

<div class="adm-stack narrow">
	{#if loadError}<p class="error" role="alert">读取设置失败：{loadError}</p>{/if}
	{#if saveError}<p class="error" role="alert">保存失败：{saveError}</p>{/if}

	{#if section === 'scan'}
		<section class="adm-card">
			<CardHead
				title="扫描"
				sub="所有设备共用"
				help="只扫 zip、cbz 和散放图片的文件夹，别的文件只计数。设置存在服务端，下一次扫描起生效。"
			/>
			{#if scan}
				<Setting
					label="自动扫描新文件"
					help="监视书库目录，有文件变化后安静 10 秒自动扫描。书库在网络盘上监视不到变化时关掉，改用定时扫描。"
				>
					{@render choices('自动扫描新文件', yesNo, scan.watch, (watch) => changeScan({ watch }), saving)}
				</Setting>
				<Setting
					label="定时扫描"
					help="从上一次扫描结束算起，给文件监视漏掉的变化兜底。服务启动时总会扫描一次。"
				>
					{@render choices(
						'定时扫描',
						intervals,
						scan.scan_interval_hours,
						(scan_interval_hours) => changeScan({ scan_interval_hours }),
						saving
					)}
				</Setting>
				<Setting
					label="系列"
					help="按卷号认时，名字只有卷号或话数（VOL_1、032、第10話、番外1）的书归进上一层文件夹的系列。第一级目录为一部作品时，书库目录下每个第一级文件夹就是一部作品，里面的书不管叫什么都归进去；适合普通漫画书库，同人志书库别开。下一次扫描起对还没归进系列的书生效。"
				>
					{@render choices(
						'系列',
						[[false, '按卷号认'], [true, '第一级目录为一部作品']] as const,
						scan.series_from_top_dir,
						(series_from_top_dir) => changeScan({ series_from_top_dir }),
						saving
					)}
				</Setting>
				<details class="adm-advanced">
					<summary>高级</summary>
					<Setting
						label="隐藏目录"
						help="以 . 开头的目录和文件通常是下载工具的临时目录，往往只有那个程序自己能读。"
					>
						{@render choices(
							'隐藏目录',
							[[false, '跳过'], [true, '扫描']] as const,
							scan.scan_hidden,
							(scan_hidden) => changeScan({ scan_hidden }),
							saving
						)}
					</Setting>
					<Setting
						label="额外跳过"
						id="extra-skip"
						help="目录或文件名，逗号分隔，可以用 * 通配，不分大小写。对文件夹里的单张图片不起作用，要跳过整本就写文件夹名。跳过的地方已入库的书保持原样。"
					>
						<form
							class="field"
							onsubmit={(event) => {
								event.preventDefault();
								changeScan({ extra_skip: split(skipText) });
							}}
						>
							<input
								id="extra-skip"
								class="adm-input lg bg"
								bind:value={skipText}
								placeholder="@eaDir, *.part"
								autocapitalize="off"
								spellcheck="false"
							/>
							<button class="adm-button" disabled={saving}>保存</button>
						</form>
					</Setting>
				</details>
			{/if}
		</section>
	{:else if section === 'metadata'}
		<MetadataSettings />
	{:else if section === 'display'}
		<section class="adm-card">
			<CardHead title="书库" sub="所有设备共用" />
			{#if general}
				<Setting
					label="书库名"
					id="library-name"
					help="显示在书库页左上角。同一台机器上开了几个实例时，桌面和手机客户端用它区分服务器。"
				>
					<form
						class="field"
						onsubmit={(event) => {
							event.preventDefault();
							changeGeneral({ name: nameText });
						}}
					>
						<input
							id="library-name"
							class="adm-input lg bg"
							bind:value={nameText}
							placeholder="书库"
							maxlength="100"
						/>
						<button class="adm-button" disabled={saving}>保存</button>
					</form>
				</Setting>
				<Setting
					label="条漫判断"
					help="按页面宽高比判断条漫并改用上下连续滚动。关闭后只认阅读器里手动打开的条漫开关。"
				>
					{@render choices(
						'条漫判断',
						[[true, '自动'], [false, '关闭']] as const,
						general.detect_webtoons,
						(detect_webtoons) => changeGeneral({ detect_webtoons }),
						saving
					)}
				</Setting>
				<Setting
					label="超分算力模式"
					help={upscaleStatus?.enabled
						? `选择按需 2x 超分使用的计算后端：混合模式会由 GPU 与 CPU 并行从任务池领页，立即生效无需重启。${
								upscaleStatus.gpu_available && upscaleStatus.cpu_available
									? `当前 GPU 与 CPU（${upscaleStatus.cpu_threads} 线程）均可用。`
									: upscaleStatus.gpu_available
										? '当前仅配置了 GPU 超分程序。'
										: `当前仅配置了 CPU 超分程序（${upscaleStatus.cpu_threads} 线程）。`
							}`
						: '当前实例未启用本地超分（需配置 --upscale-bin 或 --upscale-cpu-bin）。'}
				>
					{#if upscaleStatus?.enabled}
						<div class="adm-tabs" role="group" aria-label="超分算力模式">
							{#each upscaleModes as [value, text] (value)}
								<button
									class="adm-tab"
									aria-pressed={activeUpscaleMode === value}
									disabled={upscaleModeDisabled(value)}
									onclick={() => changeGeneral({ upscale_mode: value })}
								>
									{text}
								</button>
							{/each}
						</div>
					{:else}
						<span class="adm-state">未启用本地超分</span>
					{/if}
				</Setting>
				<Setting
					label="超分缓存上限"
					id="upscale-cache-max-mb"
					help="本地 2x 超分缓存的最大磁盘占用（MiB），超出时自动按最近最少使用顺序清理到 90%。设为 0 表示不限制。"
				>
					<form
						class="field number-field"
						novalidate
						onsubmit={(event) => {
							event.preventDefault();
							if (
								typeof upscaleCacheMaxMb !== 'number' ||
								!Number.isInteger(upscaleCacheMaxMb) ||
								upscaleCacheMaxMb < 0 ||
								upscaleCacheMaxMb > 1_048_576
							) {
								saveError = '超分缓存上限必须是 0 到 1048576 之间的整数';
								return;
							}
							changeGeneral({ upscale_cache_max_mb: upscaleCacheMaxMb });
						}}
					>
						<input
							id="upscale-cache-max-mb"
							class="adm-input lg bg"
							type="number"
							min="0"
							max="1048576"
							step="128"
							required
							bind:value={upscaleCacheMaxMb}
						/>
						<span class="unit">MiB</span>
						<button class="adm-button" disabled={saving}>保存</button>
					</form>
				</Setting>
			{/if}
		</section>

		<section class="adm-card">
			<CardHead title="这台设备" sub="存在浏览器里，只影响当前设备" />
			<Setting
				label="配色"
				help="跟随系统时，系统是深色就用“深色时用”那一套，浅色就用“浅色时用”那一套。阅读器的设置里也能改。"
			>
				<ThemePicker />
			</Setting>
			<Setting
				label="滑动动画"
				help="面板滑入和翻页时两屏左右滑动。跟随系统时，系统设置了减少动态效果就不播放；开则总是播放。"
			>
				{@render choices('滑动动画', MOTIONS, prefs.motion, (key) => set('motion', key))}
			</Setting>
			<Setting label="书库视图" help="书库页默认显示封面网格还是列表。">
				{@render choices('书库视图', views, prefs.view, (key) => set('view', key))}
			</Setting>
			<Setting label="阅读方式" help="翻页是一屏一屏地看，滚动是上下连续滚。条漫总是上下滚动。">
				{@render choices('阅读方式', modes, prefs.mode, (key) => set('mode', key))}
			</Setting>
			<Setting label="书本方向" help="日漫一般从右往左读，国漫、美漫等从左往右读；决定横屏双页排布和竖屏拆跨页的先后顺序。">
				{@render choices('书本方向', directions, prefs.direction, (key) => set('direction', key))}
			</Setting>
			<Setting
				label="翻页方向"
				help="选择如何翻到下一页，也会影响方向键和工具栏按钮。看日漫时，书本方向选“从右往左（日漫）”，翻页方向仍可单独设为“点右侧 / 左滑”。"
			>
				{@render choices('翻页方向', turnDirections, prefs.turnDirection, (key) => set('turnDirection', key))}
			</Setting>
			<Setting label="竖屏拆跨页" help="竖屏翻页时自动把宽高比达到 1.2 及以上的跨页图分成左右两屏。">
				{@render choices('竖屏拆跨页', autoOff, prefs.splitWide, (val) => set('splitWide', val))}
			</Setting>
			<Setting label="横屏双页" help="屏幕横着时一次并排显示两页。">
				{@render choices('横屏双页', yesNo, prefs.spread, (val) => set('spread', val))}
			</Setting>
		</section>
	{:else if section === 'access'}
		<section class="adm-card">
			<CardHead title="访问" sub="所有设备共用" />
			{#if general}
				<Setting
					label="允许的域名"
					id="allowed-hosts"
					help="IP、localhost 和不带点的主机名（例如 nas）总是允许；用带点的域名访问时把它加在这里，逗号分隔。用来防别的网页借域名读书库。"
				>
					<form
						class="field"
						onsubmit={(event) => {
							event.preventDefault();
							changeGeneral({ allowed_hosts: split(hostsText) });
						}}
					>
						<input
							id="allowed-hosts"
							class="adm-input lg bg"
							bind:value={hostsText}
							placeholder="nas.example.ts.net"
							autocapitalize="off"
							spellcheck="false"
						/>
						<button class="adm-button" disabled={saving}>保存</button>
					</form>
				</Setting>
			{/if}
		</section>

		<TokenSettings />
	{:else}
		<section class="adm-card">
			<CardHead
				title="启动参数"
				help="用命令行参数或环境变量设置，这里只读，改了要重启服务。"
			/>
			{#if server}
				<dl class="adm-kv left">
					<dt>内容目录</dt>
					<dd class="adm-mono">{server.content_dir}</dd>
					<dt>数据目录</dt>
					<dd class="adm-mono">{server.data_dir}</dd>
					<dt>网页目录</dt>
					<dd class="adm-mono">{server.web_dir}</dd>
					<dt>监听地址</dt>
					<dd class="adm-mono">{server.listen}</dd>
					<dt>版本</dt>
					<dd>Shuku {server.version}</dd>
				</dl>
			{/if}
		</section>
	{/if}
</div>

<style>
	.sections {
		max-width: var(--w-form);
		margin-bottom: 1rem;
	}

	.field {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		min-width: 0;
	}

	.field input {
		flex: 1;
		max-width: var(--w-input);
	}

	.number-field {
		align-items: center;
	}

	.number-field input {
		flex: 0 1 9rem;
		min-width: 5.5rem;
	}

	.unit {
		color: var(--muted);
		font-size: var(--fs-sm);
	}
</style>
