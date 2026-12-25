// 用同一套打包服务和 Chromium，分开验证阅读、手机交互、布局与控制台。
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, rename, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { createInterface } from 'node:readline';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { checkInteractions } from './interactions.mjs';
import { checkLayout } from './layout.mjs';

const { chromium } = await import(process.argv[2]);
const mobile = { viewport: { width: 390, height: 844 }, hasTouch: true };

async function startLibrary(t, args) {
	execFileSync('shuku', [...args, 'scan']);
	const server = spawn('shuku', [...args, '--listen', '127.0.0.1:0']);
	t.after(() => server.kill('SIGINT'));
	for await (const line of createInterface({ input: server.stderr })) {
		const match = line.match(/listen=(127\.0\.0\.1:\d+)/);
		if (match) return 'http://' + match[1];
	}
	assert.fail('服务未启动');
}

test('打包版书库', { timeout: 120_000 }, async (t) => {
	const browser = await chromium.launch();
	t.after(() => browser.close());
	const page = await browser.newPage(mobile);
	const root = await mkdtemp(tmpdir() + '/reading-');
	// 一页比半屏短，初次定位时视口中线落在另一页。
	for (const [index, height] of [350, 1600].entries()) {
		const image = await page.evaluate((h) => {
			const canvas = document.createElement('canvas');
			canvas.width = 400;
			canvas.height = h;
			return canvas.toDataURL().split(',')[1];
		}, height);
		for (const [name, number] of [['A', index], ['B', 1 - index]]) {
			const dir = root + '/books/' + name;
			await mkdir(dir, { recursive: true });
			await writeFile(dir + '/' + number + '.png', image, 'base64');
		}
	}
	const args = ['--data-dir', root + '/data', '--content-dir', root + '/books'];
	// 留一条确实丢失的记录，让控制台走真实的写事务。
	await mkdir(root + '/books/missing');
	await copyFile(root + '/books/A/0.png', root + '/books/missing/0.png');
	execFileSync('shuku', [...args, 'scan']);
	await rename(root + '/books/missing', root + '/removed');
	const origin = await startLibrary(t, args);
	const api = async (path, init) => {
		const response = await fetch(origin + path, init);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const { items } = await api('/api/search?sort=title');
	assert.equal(items.length, 2);
	await t.test('打开条漫不写进度，滚动后立即返回、跨设备刷新和离线续读', async (t) => {
		// 桌面端模拟局域网直连，请求计数不混入 Service Worker 接管时的补热请求。
		const context = await browser.newContext({ serviceWorkers: 'block' });
		t.after(() => context.close());
		t.after(() => page.close());
		await checkReading(page, context, origin, api, items);
	});

	const id = items[0].id;
	await api('/api/archives/' + id, {
		method: 'PATCH',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ title: '夜間読書錄'.repeat(15) + 'a'.repeat(48), add_tags: ['artist:aurora'] })
	});
	await api('/api/admin/refresh', { method: 'POST' });
	for (const [name, check] of [
		['手机触摸与抽屉焦点', checkInteractions],
		['小屏布局与长书名', checkLayout]
	]) {
		await t.test(name, async (t) => {
			const client = await browser.newPage({ ...mobile, reducedMotion: 'reduce' });
			t.after(() => client.close());
			await client.goto(origin);
			await client.locator(`main [data-id="${id}"]`).waitFor();
			await check(client, id);
		});
	}
	await t.test('删除记录成功后刷新失败，重试只读取列表', async (t) => {
		const admin = await browser.newPage({ serviceWorkers: 'block' });
		t.after(() => admin.close());
		await checkAdminRefresh(admin, origin);
	});
	await t.test('手机分话系列：最近阅读作品入口、续读、跨话同步、分组切换与单位显示', async (t) => {
		await checkChapterSeriesMobile(browser, t);
	});
	await t.test('长系列快速选话：系列页紧凑网格、区间跳转、阅读器目录与宽窄屏切换', async (t) => {
		await checkQuickChapterPicker(browser, t);
	});
	await t.test('上一话便捷跳转：翻页首话提示、滚动顶部上一话栏与目录快捷切话', async (t) => {
		await checkPreviousChapterNavigation(browser, t);
	});
	await t.test('手机竖屏拆跨页：比例阈值、书本与翻页方向解耦、单页临时整页与单本覆盖', async (t) => {
		await checkPortraitSplitAndDirection(browser, t);
	});
	await t.test('CPU 超分：短页全部可见、离线刷新、拒绝错误倍率', async (t) => {
		await checkUpscale(browser, t);
	});
	await t.test('超分体验：滚动原图优先无上限挂载、请求严格限窗与跨话预超分复用', async (t) => {
		await checkUpscaleProgressiveAndCrossChapter(browser, t);
	});
	await t.test('Round-2 UI 回归：旋转详情面板、手机批量应用、浅色页数角标与 320px 列表', async (t) => {
		await checkRound2UiRegressions(browser, t);
	});
	await t.test('顶部进度条滑块：RTL/LTR 触摸拖动、90° 旋转、滚动条漫、键盘与全屏底栏加固', async (t) => {
		await checkTopScrubber(browser, t);
	});
});

async function checkUpscale(browser, t) {
	const [cpu, models] = process.argv.slice(3);
	const root = await mkdtemp(tmpdir() + '/shuku-upscale-');
	const page = await browser.newPage(mobile);
	t.after(() => page.close());
	// Five images fit in one viewport. There is no scroll event to reveal a missed page.
	const png = await page.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 161;
		canvas.height = 64;
		const ctx = canvas.getContext('2d');
		ctx.fillStyle = 'white';
		ctx.fillRect(0, 0, 161, 64);
		ctx.fillStyle = 'black';
		ctx.fillRect(10, 5, 100, 15);
		return canvas.toDataURL().split(',')[1];
	});
	await mkdir(root + '/books/short', { recursive: true });
	for (let i = 0; i < 5; i++) await writeFile(`${root}/books/short/${i}.png`, png, 'base64');
	const bookId = async (origin) => {
		const { items } = await (await fetch(origin + '/api/search')).json();
		return items[0].id;
	};
	const args = ['--content-dir', root + '/books', '--upscale-cpu-bin', cpu];
	const origin = await startLibrary(t, [...args, '--data-dir', root + '/data']);
	await page.goto(origin);
	await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
	await page.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'scroll', upscale: true, upscalePrefetch: 0
	})));
	await page.goto(`${origin}/a/${await bookId(origin)}/read`);
	const allLoaded = () => {
		const images = [...document.querySelectorAll('.scroll-page img')];
		return images.length === 5 && images.every((img) => img.naturalWidth === 322);
	};
	await page.waitForFunction(allLoaded);
	await page.waitForFunction(async () => {
		const images = [...document.querySelectorAll('.scroll-page img')];
		return (await Promise.all(images.map((img) => caches.match(img.src)))).every(Boolean);
	});
	await page.context().setOffline(true);
	await page.reload();
	await page.waitForFunction(allLoaded);

	// A 4x tile must fail before it can be cropped into a plausible 2x JPEG.
	const wrong = await startLibrary(t, [
		...args, '--data-dir', root + '/wrong',
		'--upscale-models-dir', models, '--upscale-model', 'realesr-animevideov3-x4'
	]);
	const manifest = await fetch(`${wrong}/api/archives/${await bookId(wrong)}/pages`);
	const { pages } = await manifest.json();
	const response = await fetch(wrong + pages[0].url + '&upscale=1');
	assert.equal(response.headers.get('x-shuku-upscaled'), 'fallback');
	assert.equal(response.headers.get('cache-control'), 'no-store');
	assert.deepEqual(Buffer.from(await response.arrayBuffer()), Buffer.from(png, 'base64'));
}

async function checkUpscaleProgressiveAndCrossChapter(browser, t) {
	const [cpu] = process.argv.slice(3);
	const root = await mkdtemp(tmpdir() + '/shuku-upscale-prog-');
	const helper = await browser.newPage(mobile);
	const png = await helper.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 100;
		canvas.height = 115;
		const ctx = canvas.getContext('2d');
		ctx.fillStyle = 'white';
		ctx.fillRect(0, 0, 100, 115);
		ctx.fillStyle = 'black';
		ctx.fillRect(10, 10, 70, 25);
		return canvas.toDataURL().split(',')[1];
	});
	await helper.close();

	const makeFolder = async (rel, pages) => {
		const dir = `${root}/books/${rel}`;
		await mkdir(dir, { recursive: true });
		for (let i = 0; i < pages; i++) await writeFile(`${dir}/${i}.png`, png, 'base64');
	};
	await Promise.all([
		makeFolder('滚动长本', 12),
		makeFolder('跨话系列/第01话', 3),
		makeFolder('跨话系列/第02话', 3)
	]);
	const settingsPath = `${root}/settings.json`;
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const origin = await startLibrary(t, [
		'--data-dir', `${root}/data`,
		'--content-dir', `${root}/books`,
		'--settings', settingsPath,
		'--upscale-cpu-bin', cpu
	]);
	const api = async (path) => {
		const response = await fetch(origin + path);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const grouped = await api('/api/search?sort=title&group=series');
	const longBook = grouped.items.find((item) => item.title === '滚动长本');
	const crossSeries = grouped.items.find((item) => item.series?.name === '跨话系列').series;
	const [ch1, ch2] = (await api(`/api/series/${crossSeries.id}`)).items;
	assert.ok(longBook && ch1 && ch2);

	const makeGate = () => {
		let resolveFn = null;
		let promise = Promise.resolve();
		const hold = () => {
			promise = new Promise((resolve) => { resolveFn = resolve; });
		};
		const release = () => {
			const fn = resolveFn;
			resolveFn = null;
			promise = Promise.resolve();
			fn?.();
		};
		t.after(release);
		return { hold, release, wait: () => promise };
	};
	const makeTracker = () => {
		const waiters = [];
		const notify = () => {
			for (let i = waiters.length - 1; i >= 0; i--) {
				if (waiters[i].check()) {
					const { resolve, timer } = waiters.splice(i, 1)[0];
					clearTimeout(timer);
					resolve();
				}
			}
		};
		const waitUntil = (check, label) => {
			if (check()) return Promise.resolve();
			return new Promise((resolve, reject) => {
				const waiter = {
					check,
					resolve,
					timer: setTimeout(() => {
						const idx = waiters.indexOf(waiter);
						if (idx >= 0) waiters.splice(idx, 1);
						reject(new Error(`等待超时: ${label}`));
					}, 15_000)
				};
				waiters.push(waiter);
			});
		};
		return { notify, waitUntil };
	};

	const context = await browser.newContext({ ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	t.after(() => context.close());

	// 1. 滚动模式原图优先 + 不受预超分上限限制的挂载 + ?upscale=1 严格限定于可见页与前向预取。
	const scrollPage = await context.newPage();
	await scrollPage.goto(origin);
	await scrollPage.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'scroll', upscale: true, upscalePrefetch: 1
	})));

	const scrollGate = makeGate();
	const scrollTracker = makeTracker();
	const upscaleRequested = new Set();
	const upscaleCompleted = new Set();
	const longPageRe = new RegExp(`^/api/archives/${longBook.id}/pages/(\\d+)$`);
	await scrollPage.route(`**/api/archives/${longBook.id}/pages/*`, async (route) => {
		const url = new URL(route.request().url());
		const match = longPageRe.exec(url.pathname);
		if (match && url.searchParams.get('upscale') === '1') {
			upscaleRequested.add(Number(match[1]));
			scrollTracker.notify();
			await scrollGate.wait();
		}
		await route.continue();
	});
	scrollPage.on('response', (res) => {
		const url = new URL(res.url());
		const match = longPageRe.exec(url.pathname);
		if (match && url.searchParams.get('upscale') === '1' && res.ok()) {
			upscaleCompleted.add(Number(match[1]));
			scrollTracker.notify();
		}
	});

	scrollGate.hold();
	await scrollPage.goto(`${origin}/a/${longBook.id}/read`);
	await scrollPage.locator('.scroll').waitFor();
	// 超分请求尚在排队时，可见页及邻近缓冲立即显示原图（naturalWidth === 100）并提示正在超分。
	await scrollPage.waitForFunction(() => {
		const byIdx = new Map(
			[...document.querySelectorAll('.scroll-page img')].map((img) => [Number(img.dataset.index), img])
		);
		return [0, 1, 2, 3, 4].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 100 && !img.src.includes('upscale=1');
		});
	});
	await scrollTracker.waitUntil(() => upscaleRequested.has(0), '首页 ?upscale=1 已发出');
	await scrollPage.locator('.upscale-badge').waitFor();
	assert.match(await scrollPage.locator('.upscale-badge').innerText(), /正在超分 2x/);

	scrollGate.release();
	await scrollPage.waitForFunction(() => {
		const byIdx = new Map(
			[...document.querySelectorAll('.scroll-page img')].map((img) => [Number(img.dataset.index), img])
		);
		return [0, 1].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
		});
	});
	await scrollPage.locator('.upscale-badge').waitFor({ state: 'detached' });
	await scrollTracker.waitUntil(() => upscaleCompleted.has(2), '第 3 页前向预超分完成');
	assert.ok(
		[...upscaleRequested].every((i) => i <= 2),
		`首页窗口下离屏页不应发起超分，实际请求: ${[...upscaleRequested].join(',')}`
	);

	// 滚到中段第 6 页（index=5）：原图挂载超过旧 5 页上限（达到 7+ 页），且可见页 5/6 先显原图再升 2x。
	scrollGate.hold();
	await scrollPage.evaluate(() => {
		const scroller = document.querySelector('.scroll');
		const slot = scroller.querySelector('.scroll-page[data-index="5"]');
		scroller.scrollTop = slot.offsetTop + 15;
	});
	await scrollPage.waitForURL('**?page=5');
	await scrollPage.waitForFunction(() => {
		const imgs = [...document.querySelectorAll('.scroll-page img')];
		if (imgs.length < 7) return false;
		const byIdx = new Map(imgs.map((img) => [Number(img.dataset.index), img]));
		return [3, 4, 5, 6, 7, 8, 9].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 100 && !img.src.includes('upscale=1');
		});
	});
	await scrollTracker.waitUntil(() => upscaleRequested.has(5), '第 6 页 ?upscale=1 已发出');
	await scrollPage.locator('.upscale-badge').waitFor();
	assert.equal(await scrollPage.locator('.scroll-page[data-index="5"] img').evaluate((img) => img.naturalWidth), 100);

	scrollGate.release();
	await scrollPage.waitForFunction(() => {
		const byIdx = new Map(
			[...document.querySelectorAll('.scroll-page img')].map((img) => [Number(img.dataset.index), img])
		);
		return [5, 6].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
		});
	});
	await scrollPage.locator('.upscale-badge').waitFor({ state: 'detached' });
	await scrollTracker.waitUntil(() => upscaleCompleted.has(7), '第 8 页前向预超分完成');
	for (const forbidden of [3, 4, 8, 9, 10, 11]) {
		assert.equal(
			upscaleRequested.has(forbidden),
			false,
			`离屏页 ${forbidden} 不应触发 ?upscale=1（实际请求: ${[...upscaleRequested].join(',')}）`
		);
	}
	await scrollPage.close();

	// 2. 跨话预超分：懒加载下一话元数据、切话复用已完成与在途超分且无重复请求或误中止。
	const crossPage = await context.newPage();
	await crossPage.goto(origin);
	await crossPage.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'paged', upscale: true, upscalePrefetch: 2
	})));

	const ch2P1Gate = makeGate();
	const crossTracker = makeTracker();
	const ch1UpscaleDone = new Set();
	let ch2MetaReqs = 0;
	let ch2PagesReqs = 0;
	const ch2NormalReqs = new Map();
	const ch2UpscaleReqs = new Map();
	const ch2UpscaleDone = new Map();
	const ch2Aborted = [];
	const ch1PageRe = new RegExp(`^/api/archives/${ch1.id}/pages/(\\d+)$`);
	const ch2PageRe = new RegExp(`^/api/archives/${ch2.id}/pages/(\\d+)$`);
	const bump = (map, key) => map.set(key, (map.get(key) ?? 0) + 1);

	await crossPage.route(`**/api/archives/${ch2.id}/pages/1*`, async (route) => {
		const url = new URL(route.request().url());
		if (url.searchParams.get('upscale') === '1') {
			await ch2P1Gate.wait();
		}
		await route.continue();
	});
	crossPage.on('request', (req) => {
		const url = new URL(req.url());
		if (url.pathname === `/api/archives/${ch2.id}`) {
			ch2MetaReqs += 1;
			crossTracker.notify();
		} else if (url.pathname === `/api/archives/${ch2.id}/pages`) {
			ch2PagesReqs += 1;
			crossTracker.notify();
		} else {
			const m2 = ch2PageRe.exec(url.pathname);
			if (m2) {
				const idx = Number(m2[1]);
				if (url.searchParams.get('upscale') === '1') bump(ch2UpscaleReqs, idx);
				else bump(ch2NormalReqs, idx);
				crossTracker.notify();
			}
		}
	});
	crossPage.on('response', (res) => {
		const url = new URL(res.url());
		if (!res.ok() || url.searchParams.get('upscale') !== '1') return;
		const m1 = ch1PageRe.exec(url.pathname);
		if (m1) {
			ch1UpscaleDone.add(Number(m1[1]));
			crossTracker.notify();
		}
		const m2 = ch2PageRe.exec(url.pathname);
		if (m2) {
			bump(ch2UpscaleDone, Number(m2[1]));
			crossTracker.notify();
		}
	});
	crossPage.on('requestfailed', (req) => {
		const url = new URL(req.url());
		if (ch2PageRe.test(url.pathname) && url.searchParams.get('upscale') === '1') {
			ch2Aborted.push(`${url.pathname}${url.search}: ${req.failure()?.errorText}`);
		}
	});

	await crossPage.goto(`${origin}/a/${ch1.id}/read`);
	await crossPage.waitForFunction(() => {
		const img = document.querySelector('img.page[data-index="0"]');
		return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
	});
	await crossTracker.waitUntil(() => ch1UpscaleDone.has(1) && ch1UpscaleDone.has(2), '第 1 话后两页预超分完成');
	assert.equal(ch2MetaReqs, 0, '第 1 话剩余页数够填满预超分预算时不应提前拉取第 2 话元数据');
	assert.equal(ch2PagesReqs, 0);
	assert.equal(ch2UpscaleReqs.get(0) ?? 0, 0);

	// 翻到倒数第 2 页（page=1，剩余 1 < 2）：懒加载第 2 话元数据并预超分第 2 话第 1 页。
	ch2P1Gate.hold();
	await crossPage.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await crossPage.waitForURL('**?page=1');
	await crossTracker.waitUntil(
		() => ch2MetaReqs >= 1 && ch2PagesReqs >= 1 && (ch2UpscaleDone.get(0) ?? 0) >= 1,
		'第 2 话元数据与首页预超分完成'
	);
	assert.equal((await api(`/api/archives/${ch2.id}`)).progress, null, '跨话预取不得写入第 2 话进度');

	// 翻到末页（page=2，预算剩 2）：第 2 话第 2 页开始在途预超分（被门控住）；点击下一话切换后复用两项预取。
	await crossPage.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await crossPage.waitForURL('**?page=2');
	await crossTracker.waitUntil(() => (ch2UpscaleReqs.get(1) ?? 0) === 1, '第 2 话第 2 页开始在途预超分');
	await crossPage.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await crossPage.locator('.next-volume a').tap();
	await crossPage.waitForURL(`**/a/${ch2.id}/read`);
	await crossPage.waitForFunction(() => {
		const img = document.querySelector('img.page[data-index="0"]');
		return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
	});
	assert.equal(ch2NormalReqs.get(0) ?? 0, 0, '已预超分完成的第 2 话首页应直接渲染 2x，不应回退请求原图');
	assert.equal(ch2UpscaleReqs.get(0), 1, '切话后应复用已预超分的第 2 话首页，不应重复请求');
	assert.deepEqual(ch2Aborted, [], '切话期间不应误中止仍在新窗口内的第 2 话在途预超分');
	assert.equal(ch2UpscaleReqs.get(1), 1, '切话后应复用第 2 话第 2 页的在途预超分，不应重发第二条请求');

	// 放行在途的第 2 话第 2 页；等第 3 页开始预超分（保证第 2 页已 markReady），翻到第 2 页直接出 2x。
	ch2P1Gate.release();
	await crossTracker.waitUntil(
		() => (ch2UpscaleDone.get(1) ?? 0) === 1 && (ch2UpscaleReqs.get(2) ?? 0) >= 1,
		'第 2 话第 2 页在途预超分完成并推进到第 3 页'
	);
	await crossPage.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await crossPage.waitForURL('**?page=1');
	await crossPage.waitForFunction(() => {
		const img = document.querySelector('img.page[data-index="1"]');
		return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
	});
	assert.equal(ch2NormalReqs.get(1) ?? 0, 0);
	assert.equal(ch2UpscaleReqs.get(1), 1);
	assert.deepEqual(ch2Aborted, []);

	// 3. 滚动模式 + 超分 + 第 2 话顶部 .prev-volume-bar：验证槽位索引不偏移且可见页正常升级 2x。
	const ch2Scroll = await context.newPage();
	await ch2Scroll.goto(origin);
	await ch2Scroll.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'scroll', upscale: true, upscalePrefetch: 1
	})));
	await ch2Scroll.goto(`${origin}/a/${ch2.id}/read?page=0`);
	await ch2Scroll.locator('.scroll .prev-volume-bar').waitFor();
	await ch2Scroll.waitForFunction(() => {
		const imgs = [...document.querySelectorAll('.scroll-page img')];
		const byIdx = new Map(imgs.map((img) => [Number(img.dataset.index), img]));
		return [0, 1].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
		});
	});
	await ch2Scroll.close();
}

async function checkReading(page, context, origin, api, items) {
	// 新上下文不共享 Cookie、Service Worker 或页面内存，只能靠服务端知道另一个设备的进度。
	const desktop = await context.newPage();
	await desktop.goto(origin);
	await desktop.waitForFunction(() => document.querySelector('.count')?.textContent === '2');
	const link = '/a/' + items[0].id + '/read';
	const unread = await context.newPage();
	await unread.goto(origin + '/?f=unread');
	const card = unread.locator(`main [data-id="${items[0].id}"]`);
	await card.locator('button.title').click();
	await unread.locator('.reading-state').waitFor();
	for (const index of [1, 0]) {
		const path = '/api/archives/' + items[index].id;
		const url = origin + '/a/' + items[index].id + '/read' + (index ? '?page=1' : '');
		if (index) {
			await page.goto(url);
		} else {
			await page.goto(origin);
			await page.locator(`main a[href="${link}"]`).click();
		}
		await page.locator('.scroll').waitFor();
		// 等过进度上报的一秒合并窗口，确认没有把布局事件当成翻页。
		await delay(1300);
		assert.equal(page.url(), url);
		assert.equal((await api(path)).progress, null);
	}
	const detail = '/api/archives/' + items[0].id;
	const saved = page.waitForResponse(origin + detail + '/progress');
	await page.mouse.move(190, 400);
	await page.mouse.wheel(0, 180);
	await page.waitForURL('**?page=1');
	await page.goBack();
	const { progress } = await (await saved).json();
	assert.equal(progress.finished, true);
	assert.equal((await api(detail)).progress.page, 1);
	const show = (client, page) => client.waitForFunction(([link, page]) =>
		document.querySelector('.strip-row a')?.getAttribute('href') === link &&
		document.querySelector('.strip-row .meta')?.textContent.includes(page + '/2') &&
		document.querySelector('.count')?.textContent === '1', [link, page]);
	await Promise.all([show(page, 2), show(desktop, 2)]);
	// 这本书从未读结果里消失，但详情抽屉保持打开，仍然要显示最新进度。
	await card.waitFor({ state: 'detached' });
	await unread.locator('.reading-state .finished-button[aria-pressed="true"]').waitFor();
	assert.match(await unread.locator('.reading-state').innerText(), /读到第 2 页/);
	await unread.close();

	// 不等后台任务就消费响应体，避免测试替 Service Worker 掩盖 clone 时序问题。
	await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
	const paths = [detail, detail + '/pages', (await api(detail + '/pages')).pages[1].url];
	await page.evaluate((paths) => Promise.all(paths.map(async (p) => {
		await (await fetch(p)).arrayBuffer();
	})), paths);
	await page.waitForFunction(async (paths) => {
		const cached = await Promise.all(paths.map((p) => caches.match(p)));
		return cached.every(Boolean) && (await cached[0].json()).progress?.page === 1;
	}, paths);
	await page.context().setOffline(true);
	const offline = await page.evaluate(async (path) => {
		const response = await fetch(path);
		return { header: response.headers.get('x-shuku-offline'), book: await response.json() };
	}, detail);
	assert.equal(offline.header, '1');
	assert.equal(offline.book.progress.page, 1);

	// 另一台设备继续翻这本书，电脑只改进度条，不重新请求书库列表。
	const reloads = [];
	desktop.on('request', (r) => {
		const path = new URL(r.url()).pathname;
		if (['/api/search', '/api/recent', '/api/categories'].includes(path)) reloads.push(path);
	});
	const response = await fetch(origin + detail + '/progress', {
		method: 'PUT',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ page: 0, client_time: progress.client_time + 1 })
	});
	assert.equal((await response.json()).accepted, true);
	await show(desktop, 1);
	assert.deepEqual(reloads, []);
}

async function checkAdminRefresh(page, origin) {
	await page.goto(origin + '/admin/issues');
	await page.getByRole('tab', { name: /文件丢失/ }).click();
	const remove = page.getByRole('button', { name: '删除', exact: true });
	await remove.waitFor();

	// 只打断删除后的第一次读取。写入和手动刷新都由真实服务处理。
	let writes = 0;
	page.on('request', (request) => {
		if (request.url() === origin + '/api/admin/missing/delete') writes++;
	});
	await page.route(origin + '/api/admin/issues', (route) =>
		route.fulfill({ status: 503, json: { error: '列表暂不可用' } }), { times: 1 });
	page.once('dialog', (dialog) => dialog.accept());
	await remove.click();
	const failure = page.getByText('加载失败：列表暂不可用');
	await failure.or(page.getByText(/^没有删除：/)).waitFor();
	assert.match(await page.getByRole('status').innerText(), /删除了 1 条/, '刷新失败不能覆盖已经提交的删除结果');
	const retry = page.waitForResponse(origin + '/api/admin/issues');
	await page.getByRole('button', { name: '刷新', exact: true }).click();
	assert.equal((await (await retry).json()).missing.total, 0);
	await page.getByText('没有丢失的文件。').waitFor();
	assert.equal(await failure.count(), 0);
	assert.equal(writes, 1);
}

async function checkChapterSeriesMobile(browser, t) {
	const root = await mkdtemp(tmpdir() + '/shuku-series-');
	const helper = await browser.newPage(mobile);
	const png = await helper.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 400;
		canvas.height = 600;
		return canvas.toDataURL().split(',')[1];
	});
	await helper.close();
	const makeFolder = async (rel, pages = 3) => {
		const dir = root + '/books/' + rel;
		await mkdir(dir, { recursive: true });
		for (let i = 0; i < pages; i++) await writeFile(dir + `/${i}.png`, png, 'base64');
	};
	for (let n = 1; n <= 11; n++) await makeFolder(`新作品/第${String(n).padStart(2, '0')}话`, 3);
	for (let n = 1; n <= 3; n++) await makeFolder(`姐姐作品/${String(n).padStart(4, '0')}_1.姐姐${n}`, 2);
	for (let n = 1; n <= 2; n++) await makeFolder(`真卷作品/VOL_${n}`, 2);
	await makeFolder('独立单本', 2);

	const settingsPath = root + '/settings.json';
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const args = ['--data-dir', root + '/data', '--content-dir', root + '/books', '--settings', settingsPath];
	const origin = await startLibrary(t, args);
	const api = async (path, init) => {
		const response = await fetch(origin + path, init);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const grouped = await api('/api/search?sort=title&group=series');
	const bySeries = (name) => grouped.items.find((item) => item.series?.name === name);
	const chapterSeries = bySeries('新作品').series;
	const chItems = (await api(`/api/series/${chapterSeries.id}`)).items;
	assert.equal(chItems.length, 11);
	const volSeries = bySeries('真卷作品').series;
	const volItems = (await api(`/api/series/${volSeries.id}`)).items;
	const solo = grouped.items.find((item) => item.title === '独立单本');
	const putProgress = (id, page, client_time) =>
		api(`/api/archives/${id}/progress`, {
			method: 'PUT',
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify({ page, client_time })
		});
	// 模拟已读完第01/02/03话，更早读过独立单本。
	await putProgress(solo.id, 0, 500);
	await putProgress(chItems[0].id, 2, 1000);
	await putProgress(chItems[1].id, 2, 2000);
	await putProgress(chItems[2].id, 2, 3000);

	const context = await browser.newContext({ ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	t.after(() => context.close());
	const client = await context.newPage();
	const peer = await context.newPage();
	await client.goto(origin);
	await peer.goto(origin);

	// 书库合并卡角标、直接续读封面入口、目录标题入口与分组开关文案
	const badgeOf = (name) => client.locator('main .card', { hasText: name }).locator('.badge.pages').innerText();
	assert.equal(await badgeOf('新作品'), '11 话');
	assert.equal(await badgeOf('姐姐作品'), '3 本');
	assert.equal(await badgeOf('真卷作品'), '2 卷');
	const chapterCard = client.locator('main .card', { hasText: '新作品' });
	assert.equal(await chapterCard.locator('a.title').getAttribute('href'), `/s/${chapterSeries.id}`);
	assert.equal(await chapterCard.locator('a.cover').getAttribute('href'), `/a/${chItems[3].id}/read`);
	assert.equal(await chapterCard.locator('a.cover').getAttribute('data-sveltekit-preload-data'), 'off');
	const volCard = client.locator('main .card', { hasText: '真卷作品' });
	assert.equal(await volCard.locator('a.cover').getAttribute('href'), `/a/${volItems[0].id}/read`);
	const toggle = client.getByRole('button', { name: '系列已合并，展开全部', exact: true });
	await toggle.waitFor();

	// 最近阅读合并为作品入口：仅 2 张卡（新作品 + 独立单本），主标题不带话号，封面续读第04话。
	const recentSection = client.getByRole('region', { name: '最近阅读' });
	const recentBooks = recentSection.locator('.book');
	assert.equal(await recentBooks.count(), 2);
	const firstRecent = recentBooks.nth(0);
	assert.equal(await firstRecent.locator('.title').innerText(), '新作品');
	assert.equal(await firstRecent.locator('.title').getAttribute('href'), `/s/${chapterSeries.id}`);
	assert.equal(await firstRecent.locator('a.cover-box').getAttribute('href'), `/a/${chItems[3].id}/read`);
	assert.match(await firstRecent.innerText(), /接着 第04话/);
	assert.equal(await recentBooks.nth(1).locator('button.title').innerText(), '独立单本');

	// 点最近阅读标题进入系列页：检查「共 11 话，读完 3 话」、封面墙默认展示（不启快速选话工具栏）和「开始阅读 · 第04话」。
	await firstRecent.locator('.title').tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	assert.equal(await client.locator('main .meta').innerText(), '共 11 话，读完 3 话');
	assert.equal(await client.locator('main a.primary').innerText(), '开始阅读 · 第04话');
	assert.equal(await client.locator('ol.volumes').count(), 1);
	assert.equal(await client.locator('.chapter-grid').count(), 0);
	assert.equal(await client.locator('.chapter-tools').count(), 0);

	// 返回首页点封面直接续读第04话，翻到第2页（未读完）后再返回首页并再点封面回原页。
	await client.goBack();
	await client.waitForURL(origin + '/');
	await firstRecent.locator('a.cover-box').tap();
	await client.waitForURL(`**/a/${chItems[3].id}/read`);
	await client.locator('.paged').waitFor();
	const savedCh4 = client.waitForResponse(`${origin}/api/archives/${chItems[3].id}/progress`);
	// 手机竖屏隐藏顶栏单页按钮，从右往左翻页时轻点左侧三分之一进入下一页。
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await client.waitForURL('**?page=1');
	// 确认阅读器详情面板（手机“信息”页签）用“查看目录”“上一话”“下一话”，且翻页后开关面板不重新请求接口。
	const panelFetches = [];
	const onPanelReq = (r) => {
		const path = new URL(r.url()).pathname;
		if (/^\/api\/archives\/\d+(?:\/pages)?$/.test(path) || path === '/api/categories') {
			panelFetches.push(path);
		}
	};
	client.on('request', onPanelReq);
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).waitFor();
	await client.getByRole('link', { name: '上一话', exact: true }).waitFor();
	await client.getByRole('link', { name: '下一话', exact: true }).waitFor();
	const panelPopped = client.evaluate(
		() => new Promise((resolve) => window.addEventListener('popstate', () => resolve(true), { once: true }))
	);
	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await panelPopped;
	await client.locator('.panel').waitFor({ state: 'detached' });
	client.off('request', onPanelReq);
	assert.deepEqual(panelFetches, [], '翻页后开关阅读器浅层面板不应触发整页重新拉取');
	await client.locator('.top [aria-label="返回"]').tap();
	await savedCh4;
	await client.waitForURL(origin + '/');
	await client.waitForFunction(() => {
		const first = document.querySelector('#recent-heading')?.closest('section')?.querySelector('.book');
		return first?.textContent?.includes('第04话') && first?.textContent?.includes('2/3');
	});
	// 再次点封面续读回第04话原页（2 / 3）。
	await firstRecent.locator('a.cover-box').tap();
	await client.waitForURL(`**/a/${chItems[3].id}/read`);
	await client.waitForFunction(() => document.querySelector('.top .counter')?.textContent?.trim() === '2 / 3');
	await client.locator('.top [aria-label="返回"]').tap();
	await client.waitForURL(origin + '/');

	// 同系列跨话同步：另一设备读完第04话后，peer 的最近阅读和主书库系列封面都自动切到第05话。
	const ch4Detail = await api(`/api/archives/${chItems[3].id}`);
	await putProgress(chItems[3].id, 2, ch4Detail.progress.client_time + 10);
	await peer.waitForFunction((nextHref) => {
		const first = document.querySelector('#recent-heading')?.closest('section')?.querySelector('.book');
		const card = [...document.querySelectorAll('main .card')].find((el) => el.textContent?.includes('新作品'));
		return first?.querySelector('a.cover-box')?.getAttribute('href') === nextHref &&
			first?.textContent?.includes('接着 第05话') &&
			card?.querySelector('a.cover')?.getAttribute('href') === nextHref;
	}, `/a/${chItems[4].id}/read`);

	// 切换分组开关：展开后最近阅读显示 5 本（第04/03/02/01话 + 独立单本），切回合并恢复 2 项。
	await toggle.tap();
	await client.getByRole('button', { name: '按系列合并', exact: true }).waitFor();
	assert.equal(await recentBooks.count(), 5);
	await client.getByRole('button', { name: '按系列合并', exact: true }).tap();
	await client.getByRole('button', { name: '系列已合并，展开全部', exact: true }).waitFor();
	assert.equal(await recentBooks.count(), 2);

	// 连续切话（replace）与返回验证：从带参数的书库进系列页，再进第05话 → 详情面板点下一话到第06话 →
	// 末页浮条点下一话到第07话 → 详情面板点上一话回第06话 → 按一次返回直达系列页，再点系列页返回直回原书库参数。
	await client.goto(origin + '/?sort=title');
	await client.locator('main .card', { hasText: '新作品' }).locator('a.title').tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.locator(`a.volume[href="/a/${chItems[4].id}/read"]`).tap();
	await client.waitForURL(`**/a/${chItems[4].id}/read`);
	await client.locator('.paged').waitFor();
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '下一话', exact: true }).tap();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.locator('.paged').waitFor();
	assert.equal(await client.locator('.panel').count(), 0, '面板内切话后不应残留打开的面板');
	// P1 回归：面板内切下一话后，点浏览器 Forward 到残留前进槽再 Back，URL、标题与当前书必须始终一致。
	await client.goForward();
	await client.waitForURL(`**/a/${chItems[4].id}/read`);
	await client.waitForFunction(() => document.querySelector('.top h1')?.textContent?.includes('第05话'));
	await client.goBack();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.waitForFunction(() => document.querySelector('.top h1')?.textContent?.includes('第06话'));
	// 翻完第06话（3页）触发末页下一话浮条并切到第07话。
	for (let i = 0; i < 3; i++) await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await client.locator('.next-volume a').tap();
	await client.waitForURL(`**/a/${chItems[6].id}/read`);
	await client.locator('.paged').waitFor();
	// 详情面板点上一话回到第06话。
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '上一话', exact: true }).tap();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.locator('.paged').waitFor();
	// 仅一次系统返回应直接回到系列目录页，而不是上一话或残留面板。
	await client.goBack();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	// 系列页左上角返回应直接回到带原排序参数的书库页。
	await client.locator('nav.back-nav [aria-label="返回"]').tap();
	await client.waitForURL(origin + '/?sort=title');

	// 从系列页进阅读器后在详情面板点「查看目录」直接退回原系列页，不制造 /s ↔ read 乒乓环。
	await client.locator('main .card', { hasText: '新作品' }).locator('a.title').tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.locator(`a.volume[href="/a/${chItems[5].id}/read"]`).tap();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.goBack();
	await client.waitForURL(origin + '/?sort=title');

	// 从主书库点系列封面直接开看；详情面板点「查看目录」入栈系列页，返回回阅读器（无面板），再点返回直回书库。
	await client.locator('main .card', { hasText: '新作品' }).locator('a.cover').tap();
	await client.waitForURL(/\/a\/\d+\/read$/);
	await client.locator('.paged').waitFor();
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.goBack();
	await client.waitForURL(/\/a\/\d+\/read/);
	assert.equal(await client.locator('.panel').count(), 0);
	await client.locator('.top [aria-label="返回"]').tap();
	await client.waitForURL(origin + '/?sort=title');

	// 无站内来源页的直达阅读器（depth=0）：点左上角返回原地 replace 回书库，不留下可倒吸回阅读器的历史记录。
	const direct = await context.newPage();
	t.after(() => direct.close());
	await direct.goto(`${origin}/a/${chItems[4].id}/read?panel=detail`);
	await direct.locator('.panel').waitFor();
	assert.ok(!new URL(direct.url()).searchParams.has('panel'), 'panel=detail 应作为一次性参数立即从地址剥离');
	await direct.getByRole('tab', { name: '信息', exact: true }).tap();
	await direct.getByRole('link', { name: '相关作品', exact: true }).tap();
	await direct.waitForURL(`**/a/${chItems[4].id}`);
	await direct.goBack();
	await direct.waitForURL(`**/a/${chItems[4].id}/read`);
	assert.equal(await direct.locator('.panel').count(), 0, '从详情返回后 panel=detail 不应重新弹开面板');
	const beforeDepth = await direct.evaluate(() => history.length);
	await direct.locator('.top [aria-label="返回"]').tap();
	await direct.waitForURL(origin + '/');
	assert.equal(await direct.evaluate(() => history.length), beforeDepth, '直达阅读器返回兜底应 replace 而非 push');
}

async function checkQuickChapterPicker(browser, t) {
	const root = await mkdtemp(tmpdir() + '/shuku-picker-');
	const helper = await browser.newPage(mobile);
	const png = await helper.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 200;
		canvas.height = 300;
		return canvas.toDataURL().split(',')[1];
	});
	await helper.close();
	const makeFolder = async (rel, pages = 1) => {
		const dir = `${root}/books/${rel}`;
		await mkdir(dir, { recursive: true });
		for (let i = 0; i < pages; i++) await writeFile(`${dir}/${i}.png`, png, 'base64');
	};
	// 65 话：第0话 + 第01~62话 + 第12.5话 + 番外 温泉回，覆盖 >24 紧凑网格、>50 分段与序号偏移精确跳话。
	const folders = ['长篇作品/第0话', '长篇作品/第12.5话', '长篇作品/番外 温泉回'];
	for (let n = 1; n <= 62; n++) folders.push(`长篇作品/第${String(n).padStart(2, '0')}话`);
	await Promise.all([
		...folders.map((rel) => makeFolder(rel, rel.endsWith('第54话') || rel.endsWith('第55话') ? 2 : 1)),
		makeFolder('独立单本', 2)
	]);

	const settingsPath = `${root}/settings.json`;
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const args = ['--data-dir', `${root}/data`, '--content-dir', `${root}/books`, '--settings', settingsPath];
	const origin = await startLibrary(t, args);
	const api = async (path, init) => {
		const response = await fetch(origin + path, init);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const grouped = await api('/api/search?sort=title&group=series');
	const longSeries = grouped.items.find((item) => item.series?.name === '长篇作品').series;
	assert.equal(longSeries.unit, 'chapter');
	const longItems = (await api(`/api/series/${longSeries.id}`)).items;
	assert.equal(longItems.length, 65);
	const solo = grouped.items.find((item) => item.title === '独立单本');
	const findCh = (suffix) => longItems.find((item) => item.title === `长篇作品 ${suffix}`);
	const ch0 = findCh('第0话');
	const ch12 = findCh('第12话');
	const ch54 = findCh('第54话');
	const ch55 = findCh('第55话');
	const ch56 = findCh('第56话');
	const ch58 = findCh('第58话');
	const chLast = findCh('番外 温泉回');
	assert.ok(ch0 && ch12 && ch54 && ch55 && ch56 && ch58 && chLast);

	// 标记第54话已读完，使系列续读落到第二区间（51–65）的第55话。
	await api(`/api/archives/${ch54.id}/progress`, {
		method: 'PUT',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ page: 1, client_time: 1000 })
	});

	// 1. 系列页 /s/[id]：>24 话默认紧凑网格、50 话区间、定位当前、正/倒序、精确跳话、关键词筛选与切回封面墙。
	const mobileCtx = await browser.newContext({ ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	t.after(() => mobileCtx.close());
	const page = await mobileCtx.newPage();
	await page.goto(`${origin}/s/${longSeries.id}`);
	await page.locator('.chapter-grid').waitFor();
	assert.equal(await page.locator('ol.volumes').count(), 0, '>24 话分话系列应默认使用紧凑网格');
	const viewGroup = page.getByRole('group', { name: '视图方式' });
	assert.equal(await viewGroup.getByRole('button', { name: '紧凑', exact: true }).getAttribute('aria-pressed'), 'true');
	assert.equal(await viewGroup.getByRole('button', { name: '封面', exact: true }).getAttribute('aria-pressed'), 'false');

	const rangeGroup = page.getByRole('group', { name: '区间选择' });
	const pills = rangeGroup.locator('button.range-pill');
	assert.deepEqual(
		(await pills.allInnerTexts()).map((s) => s.trim()),
		['1–50', '51–65']
	);
	assert.equal(await pills.nth(1).getAttribute('aria-pressed'), 'true');
	assert.equal(await page.getByRole('button', { name: '定位当前', exact: true }).count(), 0);
	assert.equal(await page.locator('.chapter-tile').count(), 15);
	assert.equal((await page.locator('.chapter-tile[aria-current="page"]').innerText()).trim(), '第55话');

	// 切到 1–50 区间，验证定位当前出现并能跳回包含第55话的区间。
	await pills.nth(0).tap();
	assert.equal(await pills.nth(0).getAttribute('aria-pressed'), 'true');
	assert.equal(await page.locator('.chapter-tile').count(), 50);
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '第0话');
	const locateBtn = page.getByRole('button', { name: '定位当前', exact: true });
	await locateBtn.waitFor();
	await locateBtn.tap();
	assert.equal(await pills.nth(1).getAttribute('aria-pressed'), 'true');
	assert.equal(await locateBtn.count(), 0);
	assert.equal((await page.locator('.chapter-tile[aria-current="page"]').innerText()).trim(), '第55话');

	// 切换倒序 / 正序，区间标签与首项随之切换。
	const sortGroup = page.getByRole('group', { name: '排序方式' });
	await sortGroup.getByRole('button', { name: '倒序', exact: true }).tap();
	assert.equal(await sortGroup.getByRole('button', { name: '倒序', exact: true }).getAttribute('aria-pressed'), 'true');
	assert.deepEqual(
		(await pills.allInnerTexts()).map((s) => s.trim()),
		['65–16', '15–1']
	);
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '番外 温泉回');
	assert.equal((await page.locator('.chapter-tile[aria-current="page"]').innerText()).trim(), '第55话');
	await sortGroup.getByRole('button', { name: '正序', exact: true }).tap();
	assert.deepEqual(
		(await pills.allInnerTexts()).map((s) => s.trim()),
		['1–50', '51–65']
	);
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '第0话');

	// 关键词筛选、小数话号与数字精确跳话 + Enter（即使第0话使序号偏移，搜 12 仍精确跳第12话而非第11话）。
	const searchInput = page.locator('.chapter-search input');
	await searchInput.fill('温泉');
	assert.equal(await page.locator('.range-row').count(), 0);
	assert.equal(await page.locator('.chapter-tile').count(), 1);
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '番外 温泉回');
	await page.getByRole('button', { name: '清除搜索', exact: true }).tap();
	assert.equal(await searchInput.inputValue(), '');
	await page.locator('.range-row').waitFor();

	await searchInput.fill('12.5');
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '第12.5话');
	await searchInput.fill('12');
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '第12话');
	await searchInput.press('Enter');
	await page.waitForURL(`**/a/${ch12.id}/read`);
	await page.locator('.paged').waitFor();

	// 返回系列页，验证切回「封面」封面墙并可切回「紧凑」。
	await page.goBack();
	await page.waitForURL(`**/s/${longSeries.id}`);
	await page.locator('.chapter-grid').waitFor();
	await viewGroup.getByRole('button', { name: '封面', exact: true }).tap();
	assert.equal(await viewGroup.getByRole('button', { name: '封面', exact: true }).getAttribute('aria-pressed'), 'true');
	await page.locator('ol.volumes').waitFor();
	assert.equal(await page.locator('.chapter-grid').count(), 0);
	assert.equal(await page.locator('ol.volumes a.volume').count(), 15);
	await viewGroup.getByRole('button', { name: '紧凑', exact: true }).tap();
	await page.locator('.chapter-grid').waitFor();

	// 2. 阅读器内独立单本无「目录」页签与视图切换（窄屏 + 宽屏）。
	await page.goto(`${origin}/a/${solo.id}/read`);
	await page.locator('.paged').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.locator('.detail-tabs').waitFor();
	assert.deepEqual(
		(await page.locator('.detail-tabs [role="tab"]').allInnerTexts()).map((s) => s.trim()),
		['页面', '信息', '相似']
	);
	assert.equal(await page.locator('.overview-switch').count(), 0);

	// 3. 阅读器内手机 320px + 125% 大字号：4 页签零溢出、目录懒加载、当前话高亮、SPA replace 切话单次返回退出。
	await page.setViewportSize({ width: 320, height: 844 });
	await page.goto(`${origin}/s/${longSeries.id}`);
	await page.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	await page.locator('.chapter-grid').waitFor();
	await page.locator('.chapter-tile[aria-current="page"]').tap();
	await page.waitForURL(`**/a/${ch55.id}/read`);
	await page.locator('.paged').waitFor();

	let mobileSeriesFetches = 0;
	const onMobileReq = (req) => {
		if (new URL(req.url()).pathname === `/api/series/${longSeries.id}`) mobileSeriesFetches += 1;
	};
	page.on('request', onMobileReq);
	await page.locator('.top [aria-label="详情"]').tap();
	await page.locator('.detail-tabs').waitFor();
	assert.deepEqual(
		(await page.locator('.detail-tabs [role="tab"]').allInnerTexts()).map((s) => s.trim()),
		['页面', '目录', '信息', '相似']
	);
	const tabLayout = await page.evaluate(() => {
		const panel = document.querySelector('.panel');
		const tabs = document.querySelector('.detail-tabs');
		const buttons = [...document.querySelectorAll('.detail-tabs [role="tab"]')];
		const tabsRect = tabs.getBoundingClientRect();
		const clipped = buttons.some((btn) => {
			const r = btn.getBoundingClientRect();
			return r.left < tabsRect.left - 1 || r.right > tabsRect.right + 1 || btn.scrollWidth > btn.clientWidth + 1;
		});
		return {
			panelOverflow: panel.scrollWidth - panel.clientWidth,
			tabsOverflow: tabs.scrollWidth - tabs.clientWidth,
			clipped
		};
	});
	assert.ok(tabLayout.panelOverflow <= 1, `阅读器详情窄屏大字号横向溢出: ${tabLayout.panelOverflow}px`);
	assert.ok(tabLayout.tabsOverflow <= 1, `阅读器详情四页签横向溢出: ${tabLayout.tabsOverflow}px`);
	assert.equal(tabLayout.clipped, false, '阅读器详情四页签按钮被裁切');
	assert.equal(mobileSeriesFetches, 0, '停在「页面」页签时不应提前请求系列目录');

	const tocLoaded = page.waitForResponse(`${origin}/api/series/${longSeries.id}`);
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await tocLoaded;
	assert.equal(mobileSeriesFetches, 1);
	await page.locator('.overview-pages .chapter-grid').waitFor();
	assert.equal(
		await page.locator('.overview-pages .range-pill.active').innerText(),
		'51–65'
	);
	const mobileCurrentTile = page.locator('.overview-pages .chapter-tile[aria-current="page"]');
	assert.equal((await mobileCurrentTile.innerText()).trim(), '第55话');
	assert.equal(await mobileCurrentTile.evaluate((el) => el.classList.contains('active')), true);
	// 验证目录顶部「上一话 / 下一话」快捷栏在 320px/125% 深浅色下零溢出、等宽不裁切，且 SPA replace 切话单次返回退出。
	const checkQuickNavLayout = async (client, label) => {
		const stats = await client.evaluate(() => {
			const panel = document.querySelector('.panel');
			const nav = document.querySelector('.overview-pages .chapter-quick-nav');
			const picker = document.querySelector('.overview-pages .chapter-picker');
			const items = [...nav.children];
			const navRect = nav.getBoundingClientRect();
			const pickerRect = picker?.getBoundingClientRect();
			const widths = items.map((el) => el.getBoundingClientRect().width);
			const clipped = items.some((el) => {
				const r = el.getBoundingClientRect();
				return r.left < navRect.left - 1 || r.right > navRect.right + 1 || el.scrollWidth > el.clientWidth + 1;
			});
			const hittable = items.every((el) => {
				if (el.disabled) return true;
				const r = el.getBoundingClientRect();
				const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
				return el.contains(hit);
			});
			return {
				panelOverflow: panel ? panel.scrollWidth - panel.clientWidth : 999,
				navOverflow: nav.scrollWidth - nav.clientWidth,
				abovePicker: !pickerRect || navRect.bottom <= pickerRect.top + 1,
				equalWidth: widths.length === 2 && Math.abs(widths[0] - widths[1]) <= 1.5,
				clipped,
				hittable
			};
		});
		assert.ok(stats.panelOverflow <= 1, `${label}: 面板横向溢出 ${stats.panelOverflow}px`);
		assert.ok(stats.navOverflow <= 1, `${label}: 目录快捷栏横向溢出 ${stats.navOverflow}px`);
		assert.equal(stats.abovePicker, true, `${label}: 目录快捷栏应位于 ChapterPicker 上方`);
		assert.equal(stats.equalWidth, true, `${label}: 上一话与下一话按钮应保持对称等宽`);
		assert.equal(stats.clipped, false, `${label}: 目录快捷栏按钮被裁切`);
		assert.equal(stats.hittable, true, `${label}: 目录快捷栏可用按钮应可直接命中`);
	};
	for (const colorScheme of ['dark', 'light']) {
		await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
		await page.waitForFunction((scheme) => document.documentElement.style.colorScheme === scheme, colorScheme);
		await checkQuickNavLayout(page, `手机目录快捷栏(${colorScheme})`);
	}
	await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
	const mobileQuickNav = page.locator('.overview-pages .chapter-quick-nav');
	assert.equal(await mobileQuickNav.getByRole('link', { name: '上一话', exact: true }).getAttribute('href'), `/a/${ch54.id}/read`);
	assert.equal(await mobileQuickNav.getByRole('link', { name: '下一话', exact: true }).getAttribute('href'), `/a/${ch56.id}/read`);
	page.off('request', onMobileReq);

	await mobileQuickNav.getByRole('link', { name: '上一话', exact: true }).tap();
	await page.waitForURL(`**/a/${ch54.id}/read`);
	await page.locator('.paged').waitFor();
	assert.equal(await page.locator('.panel').count(), 0);
	await page.locator('.top [aria-label="详情"]').tap();
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await page.locator('.overview-pages .chapter-grid').waitFor();
	await mobileQuickNav.getByRole('link', { name: '下一话', exact: true }).tap();
	await page.waitForURL(`**/a/${ch55.id}/read`);
	await page.locator('.paged').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await page.locator('.overview-pages .chapter-grid').waitFor();

	await page.locator('.overview-pages .chapter-tile', { hasText: '第58话' }).tap();
	await page.waitForURL(`**/a/${ch58.id}/read`);
	await page.locator('.paged').waitFor();
	assert.equal(await page.locator('.panel').count(), 0);
	await page.goBack();
	await page.waitForURL(`**/s/${longSeries.id}`);

	// 首话与末话边界：不可用方向呈禁用态且两侧仍保持对称零溢出。
	await page.goto(`${origin}/a/${ch0.id}/read`);
	await page.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	await page.locator('.paged').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await page.locator('.overview-pages .chapter-quick-nav').waitFor();
	assert.equal(await mobileQuickNav.getByRole('button', { name: '上一话', exact: true }).isDisabled(), true);
	assert.equal(await mobileQuickNav.getByRole('link', { name: '下一话', exact: true }).count(), 1);
	await checkQuickNavLayout(page, '手机首话目录快捷栏');

	await page.goto(`${origin}/a/${chLast.id}/read`);
	await page.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	await page.locator('.paged').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await page.locator('.overview-pages .chapter-quick-nav').waitFor();
	assert.equal(await mobileQuickNav.getByRole('link', { name: '上一话', exact: true }).count(), 1);
	assert.equal(await mobileQuickNav.getByRole('button', { name: '下一话', exact: true }).isDisabled(), true);
	await checkQuickNavLayout(page, '手机末话目录快捷栏');

	// 4. 宽屏桌面端：独立单本无切换；系列书默认「页面」，切到「目录」懒加载一次，点当前话直接关闭面板。
	const desktopCtx = await browser.newContext({
		viewport: { width: 1280, height: 800 },
		serviceWorkers: 'block',
		reducedMotion: 'reduce'
	});
	t.after(() => desktopCtx.close());
	const desktop = await desktopCtx.newPage();
	await desktop.goto(`${origin}/a/${solo.id}/read`);
	await desktop.locator('.paged').waitFor();
	await desktop.locator('.top [aria-label="详情"]').click();
	await desktop.locator('.panel').waitFor();
	assert.equal(await desktop.locator('.overview-switch').count(), 0);
	assert.equal(await desktop.getByRole('button', { name: '目录', exact: true }).count(), 0);

	await desktop.goto(`${origin}/s/${longSeries.id}`);
	await desktop.locator('.chapter-grid').waitFor();
	await desktop.locator('.chapter-tile[aria-current="page"]').click();
	await desktop.waitForURL(`**/a/${ch55.id}/read`);
	await desktop.locator('.paged').waitFor();
	let desktopSeriesFetches = 0;
	desktop.on('request', (req) => {
		if (new URL(req.url()).pathname === `/api/series/${longSeries.id}`) desktopSeriesFetches += 1;
	});
	await desktop.locator('.top [aria-label="详情"]').click();
	const switchGroup = desktop.locator('.overview-switch').getByRole('group', { name: '视图切换' });
	await switchGroup.waitFor();
	assert.equal(await switchGroup.getByRole('button', { name: '页面', exact: true }).getAttribute('aria-pressed'), 'true');
	assert.equal(await switchGroup.getByRole('button', { name: '目录', exact: true }).getAttribute('aria-pressed'), 'false');
	assert.equal(await desktop.locator('.overview-pages .chapter-quick-nav').count(), 0);
	assert.equal(desktopSeriesFetches, 0, '宽屏默认「页面」不应提前请求系列目录');

	const desktopToc = desktop.waitForResponse(`${origin}/api/series/${longSeries.id}`);
	await switchGroup.getByRole('button', { name: '目录', exact: true }).click();
	await desktopToc;
	assert.equal(desktopSeriesFetches, 1);
	await desktop.locator('.overview-pages .chapter-grid').waitFor();
	assert.match(await desktop.locator('.overview-switch').innerText(), /共 65 话，读完 1 话/);
	await checkQuickNavLayout(desktop, '桌面目录快捷栏');
	const desktopQuickNav = desktop.locator('.overview-pages .chapter-quick-nav');
	assert.equal(await desktopQuickNav.getByRole('link', { name: '上一话', exact: true }).getAttribute('href'), `/a/${ch54.id}/read`);
	assert.equal(await desktopQuickNav.getByRole('link', { name: '下一话', exact: true }).getAttribute('href'), `/a/${ch56.id}/read`);
	const currentTile = desktop.locator('.overview-pages .chapter-tile[aria-current="page"]');
	assert.equal((await currentTile.innerText()).trim(), '第55话');
	await currentTile.click();
	await desktop.locator('.panel').waitFor({ state: 'detached' });
	assert.equal(new URL(desktop.url()).pathname, `/a/${ch55.id}/read`);

	// 同阅读器实例再次打开详情：复用已加载目录，不重复请求 /api/series/{id}；通过目录快捷「上一话」SPA replace 切话并单次返回退出。
	await desktop.locator('.top [aria-label="详情"]').click();
	await desktop.locator('.overview-pages .chapter-grid').waitFor();
	assert.equal(desktopSeriesFetches, 1);
	await desktopQuickNav.getByRole('link', { name: '上一话', exact: true }).click();
	await desktop.waitForURL(`**/a/${ch54.id}/read`);
	await desktop.locator('.paged').waitFor();
	assert.equal(await desktop.locator('.panel').count(), 0);
	await desktop.goBack();
	await desktop.waitForURL(`**/s/${longSeries.id}`);
}

async function checkPreviousChapterNavigation(browser, t) {
	const root = await mkdtemp(tmpdir() + '/shuku-prev-ch-');
	const helper = await browser.newPage(mobile);
	const png = await helper.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 400;
		canvas.height = 600;
		return canvas.toDataURL().split(',')[1];
	});
	await helper.close();

	const makeFolder = async (rel, pages = 3) => {
		const dir = `${root}/books/${rel}`;
		await mkdir(dir, { recursive: true });
		for (let i = 0; i < pages; i++) await writeFile(`${dir}/${i}.png`, png, 'base64');
	};
	await Promise.all([
		makeFolder('回翻作品/第01话', 3),
		makeFolder('回翻作品/第02话', 3),
		makeFolder('回翻作品/第03话', 1),
		makeFolder('独立单本', 3)
	]);

	const settingsPath = `${root}/settings.json`;
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const origin = await startLibrary(t, [
		'--data-dir', `${root}/data`,
		'--content-dir', `${root}/books`,
		'--settings', settingsPath
	]);
	const api = async (path) => {
		const response = await fetch(origin + path);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const grouped = await api('/api/search?sort=title&group=series');
	const workSeries = grouped.items.find((item) => item.series?.name === '回翻作品').series;
	const [ch1, ch2, ch3] = (await api(`/api/series/${workSeries.id}`)).items;
	const solo = grouped.items.find((item) => item.title === '独立单本');
	assert.ok(ch1 && ch2 && ch3 && solo);

	const context = await browser.newContext({ ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	t.after(() => context.close());
	const page = await context.newPage();

	// 1. 翻页模式：第 2 话首页倒翻弹出对称上一话提示，可关闭或前翻自动收起，点击「上一话」走 SPA replace 单次返回退出。
	await page.goto(`${origin}/s/${workSeries.id}`);
	await page.locator(`a.volume[href="/a/${ch2.id}/read"]`).tap();
	await page.waitForURL(`**/a/${ch2.id}/read`);
	await page.locator('.paged').waitFor();
	assert.equal(await page.locator('.prev-volume').count(), 0);

	// 默认从右往左：轻点右侧三分之一倒翻，在首页触发「已是这一话第一页」+「上一话」。
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	const prevPrompt = page.locator('.prev-volume');
	await prevPrompt.waitFor();
	assert.match(await prevPrompt.innerText(), /已是这一话第一页/);
	assert.equal(await prevPrompt.getByRole('link', { name: '上一话', exact: true }).getAttribute('href'), `/a/${ch1.id}/read`);
	assert.equal(await page.locator('.next-volume').count(), 0);

	// 在 320px / 125% 深浅色下验证首话提示零溢出、按钮完整可见可点击。
	await page.setViewportSize({ width: 320, height: 844 });
	await page.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	for (const colorScheme of ['dark', 'light']) {
		await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
		await page.waitForFunction((scheme) => document.documentElement.style.colorScheme === scheme, colorScheme);
		const fit = await page.evaluate(() => {
			const el = document.querySelector('.prev-volume');
			const r = el.getBoundingClientRect();
			const link = el.querySelector('a');
			const close = el.querySelector('button[aria-label="关闭"]');
			const lr = link.getBoundingClientRect();
			const cr = close.getBoundingClientRect();
			const lHit = document.elementFromPoint((lr.left + lr.right) / 2, (lr.top + lr.bottom) / 2);
			const cHit = document.elementFromPoint((cr.left + cr.right) / 2, (cr.top + cr.bottom) / 2);
			return {
				overflow: el.scrollWidth - el.clientWidth,
				inside: r.left >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1,
				hittable: link.contains(lHit) && close.contains(cHit)
			};
		});
		assert.ok(fit.overflow <= 1, `翻页首话提示(${colorScheme})横向溢出: ${fit.overflow}px`);
		assert.equal(fit.inside, true, `翻页首话提示(${colorScheme})超出视口`);
		assert.equal(fit.hittable, true, `翻页首话提示(${colorScheme})按钮不可点击`);
	}
	await page.setViewportSize({ width: 390, height: 844 });
	await page.evaluate(() => { document.documentElement.style.fontSize = '100%'; });
	await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });

	// 点击关闭按钮收起提示。
	await prevPrompt.locator('[aria-label="关闭"]').tap();
	await prevPrompt.waitFor({ state: 'detached' });

	// 再次倒翻弹出提示，向前翻页自动收起。
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await prevPrompt.waitFor();
	await page.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await page.waitForURL('**?page=1');
	await prevPrompt.waitFor({ state: 'detached' });

	// 退回第 1 页不弹出提示，继续倒翻再次弹出，点击「上一话」SPA replace 切到第 1 话。
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await page.waitForURL('**?page=0');
	assert.equal(await prevPrompt.count(), 0);
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await prevPrompt.waitFor();
	await prevPrompt.getByRole('link', { name: '上一话', exact: true }).tap();
	await page.waitForURL(`**/a/${ch1.id}/read`);
	await page.locator('.paged').waitFor();
	// 第 1 话无上一话：首页倒翻不得弹出提示。
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	assert.equal(await prevPrompt.count(), 0);
	// 单次返回直接退出阅读器回到系列页。
	await page.goBack();
	await page.waitForURL(`**/s/${workSeries.id}`);

	// 单页末话：倒翻弹出上一话提示，前翻立即清除上一话提示（不残留）。
	await page.locator(`a.volume[href="/a/${ch3.id}/read"]`).tap();
	await page.waitForURL(`**/a/${ch3.id}/read`);
	await page.locator('.paged').waitFor();
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await prevPrompt.waitFor();
	await page.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await prevPrompt.waitFor({ state: 'detached' });
	await page.goBack();
	await page.waitForURL(`**/s/${workSeries.id}`);

	// 2. 滚动模式：第 2 话顶部内联 .prev-volume-bar 不盖图、不偏移页码、不产生负进度，滚顶点击 SPA replace 切回第 1 话。
	await page.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({ mode: 'scroll' })));
	await page.goto(`${origin}/s/${workSeries.id}`);
	await page.locator(`a.volume[href="/a/${ch2.id}/read"]`).tap();
	await page.waitForURL(`**/a/${ch2.id}/read`);
	await page.locator('.scroll').waitFor();
	await page.locator('.scroll .prev-volume-bar').waitFor();
	const scrollInit = await page.evaluate(() => {
		const scroller = document.querySelector('.scroll');
		const bar = scroller.querySelector(':scope > .prev-volume-bar');
		const slots = [...scroller.querySelectorAll(':scope > .scroll-page')];
		const barRect = bar.getBoundingClientRect();
		const slot0Rect = slots[0].getBoundingClientRect();
		return {
			slotCount: slots.length,
			indices: slots.map((el) => Number(el.dataset.index)),
			barBeforeFirst: bar.nextElementSibling === slots[0],
			noOverlap: barRect.bottom <= slot0Rect.top + 1,
			slot0Offset: slots[0].offsetTop,
			scrollTop: scroller.scrollTop
		};
	});
	assert.equal(scrollInit.slotCount, 3);
	assert.deepEqual(scrollInit.indices, [0, 1, 2]);
	assert.equal(scrollInit.barBeforeFirst, true);
	assert.equal(scrollInit.noOverlap, true, '.prev-volume-bar 不得覆盖第一页图片');
	assert.ok(scrollInit.slot0Offset > 0, '.prev-volume-bar 应位于第一页上方');
	assert.ok(
		Math.abs(scrollInit.scrollTop - scrollInit.slot0Offset) <= 2,
		`初次打开滚动阅读器应精准定位到第一页 (scrollTop=${scrollInit.scrollTop}, slot0=${scrollInit.slot0Offset})`
	);
	assert.equal((await page.locator('.top .counter').innerText()).trim(), '1 / 3');

	// 滚到 scrollTop = 0 露出顶部「上一话」，页码保持 1 / 3 且地址不含负页码。
	await page.evaluate(() => {
		const scroller = document.querySelector('.scroll');
		scroller.scrollTop = 0;
		scroller.dispatchEvent(new Event('scroll'));
	});
	await delay(100);
	assert.equal((await page.locator('.top .counter').innerText()).trim(), '1 / 3');
	assert.ok(!new URL(page.url()).searchParams.get('page')?.startsWith('-'));
	const barLink = page.locator('.prev-volume-bar a');
	assert.equal((await barLink.innerText()).trim(), '上一话');
	assert.equal(await barLink.getAttribute('href'), `/a/${ch1.id}/read`);
	assert.equal(
		await barLink.evaluate((el) => {
			const r = el.getBoundingClientRect();
			const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
			return r.top >= 0 && r.bottom <= innerHeight && el.contains(hit);
		}),
		true,
		'滚到顶部后 .prev-volume-bar 链接应可见且可点击'
	);

	// 点击顶部「上一话」走 SPA replace 切到第 1 话，第 1 话不渲染 .prev-volume-bar，单次返回直回系列页。
	await barLink.tap();
	await page.waitForURL(`**/a/${ch1.id}/read`);
	await page.locator('.scroll').waitFor();
	assert.equal(await page.locator('.prev-volume-bar').count(), 0, '首话滚动模式不应渲染 .prev-volume-bar');
	await page.goBack();
	await page.waitForURL(`**/s/${workSeries.id}`);

	// 独立单本滚动模式不渲染 .prev-volume-bar。
	await page.goto(`${origin}/a/${solo.id}/read`);
	await page.locator('.scroll').waitFor();
	assert.equal(await page.locator('.prev-volume-bar').count(), 0, '独立单本滚动模式不应渲染 .prev-volume-bar');
}

async function checkPortraitSplitAndDirection(browser, t) {
	const root = await mkdtemp(tmpdir() + '/shuku-split-');
	const helper = await browser.newPage(mobile);
	const makePng = (width, height) =>
		helper.evaluate(([w, h]) => {
			const canvas = document.createElement('canvas');
			canvas.width = w;
			canvas.height = h;
			return canvas.toDataURL().split(',')[1];
		}, [width, height]);
	const portrait = await makePng(400, 600);
	const slightlyWide = await makePng(440, 400);
	const spread = await makePng(800, 500);
	await helper.close();

	const writeBook = async (name, images) => {
		const dir = `${root}/books/${name}`;
		await mkdir(dir, { recursive: true });
		for (const [i, data] of images.entries()) {
			await writeFile(`${dir}/${i}.png`, data, 'base64');
		}
	};
	await writeBook('A_日漫跨页', [portrait, slightlyWide, spread, portrait]);
	await writeBook('B_另一本跨页', [spread, portrait]);

	const args = ['--data-dir', `${root}/data`, '--content-dir', `${root}/books`];
	const origin = await startLibrary(t, args);
	const api = async (path) => {
		const response = await fetch(origin + path);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const { items } = await api('/api/search?sort=title');
	assert.equal(items.length, 2);
	const [bookA, bookB] = items;

	const context = await browser.newContext({ ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	t.after(() => context.close());
	const client = await context.newPage();
	const counterText = () => client.locator('.top .counter').innerText();
	const waitCounter = (expected) =>
		client.waitForFunction(
			(want) => document.querySelector('.top .counter')?.textContent?.trim() === want,
			expected
		);

	await client.goto(`${origin}/a/${bookA.id}/read`);
	await client.locator('.paged').waitFor();
	await waitCounter('1 / 4');
	assert.equal(await client.locator('.split-toggle').count(), 0);

	// 默认书本方向=右→左、翻页方向=跟随：点左侧进入第2页（440x400，宽高比 1.1 < 1.2，不拆跨页）。
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter('2 / 4');
	assert.equal(await client.locator('.split-toggle').count(), 0);
	assert.equal(await client.locator('img.page.split').count(), 0);

	// 再点左侧进入第3页（800x500，宽高比 1.6 >= 1.2，竖屏自动先拆右半页）。
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter('3·右 / 4');
	assert.equal(await client.locator('img.page.split.right-half').count(), 1);
	const splitBtn = client.locator('.split-toggle');
	await splitBtn.waitFor();
	assert.equal((await splitBtn.innerText()).trim(), '整页');

	// The panel can fit while the segmented control clips its last button.
	await client.locator('.top [aria-label="阅读设置"]').tap();
	await client.locator('.panel .settings').waitFor();
	await client.setViewportSize({ width: 320, height: 844 });
	await client.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	const bookSettings = client.locator('section[aria-label="这本书的阅读设置"]');
	const deviceSettings = client.locator('section[aria-label="这台设备的阅读设置"]');
	for (const colorScheme of ['dark', 'light']) {
		await client.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
		await client.waitForFunction((scheme) => {
			if (document.documentElement.style.colorScheme !== scheme) return false;
			const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim();
			const buttons = [...document.querySelectorAll('.settings .segmented button.on')];
			if (!accent || buttons.length === 0) return false;
			const probe = document.createElement('span');
			probe.style.color = accent;
			document.body.append(probe);
			const expected = getComputedStyle(probe).color;
			probe.remove();
			return buttons.every((btn) => getComputedStyle(btn).backgroundColor === expected);
		}, colorScheme);
		const overflow = await client.evaluate(() => {
			const panel = document.querySelector('.panel');
			return panel ? panel.scrollWidth - panel.clientWidth : 999;
		});
		assert.ok(overflow <= 1, `阅读设置窄屏大字号(${colorScheme})出现横向溢出: ${overflow}px`);

		// 「书本方向」说明以日漫 / 国漫、美漫解释，单本区展示实时解析后的「跟随」值，「条漫」与「翻页方向」零溢出。
		const bookDirHint = await bookSettings.getByRole('group', { name: '书本方向' }).locator('..').locator('.setting-hint').innerText();
		assert.match(bookDirHint, /日漫.*右→左.*国漫、美漫.*左→右/);
		assert.match(bookDirHint, /“跟随”当前为右→左/);
		const deviceDirHint = await deviceSettings.getByRole('group', { name: '书本方向' }).locator('..').locator('.setting-hint').innerText();
		assert.match(deviceDirHint, /日漫.*右→左.*国漫、美漫.*左→右/);
		const webtoonGroup = bookSettings.getByRole('group', { name: '条漫' });
		assert.ok(
			await webtoonGroup.evaluate((group) => group.scrollWidth <= group.clientWidth + 1),
			`单本「条漫」分段按钮(${colorScheme})出现横向溢出`
		);
		const turnDirection = client.getByRole('group', { name: '翻页方向' });
		assert.ok(await turnDirection.evaluate((group) => group.scrollWidth <= group.clientWidth + 1));

		// 分段选中态 .segmented button.on 必须与未选中兄弟和底槽有清晰对比度，文字在强调色上可读。
		const contrastCheck = await client.evaluate(() => {
			const toRgba = (css) => {
				const canvas = document.createElement('canvas');
				canvas.width = canvas.height = 1;
				const ctx = canvas.getContext('2d');
				ctx.clearRect(0, 0, 1, 1);
				ctx.fillStyle = css;
				ctx.fillRect(0, 0, 1, 1);
				const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
				return [r, g, b, a / 255];
			};
			const lum = ([r, g, b]) => {
				const [R, G, B] = [r, g, b].map((v) => {
					const c = v / 255;
					return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
				});
				return 0.2126 * R + 0.7152 * G + 0.0722 * B;
			};
			const ratio = (a, b) => {
				const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
				return (x + 0.05) / (y + 0.05);
			};
			const bad = [];
			for (const group of document.querySelectorAll('.settings .segmented')) {
				const active = group.querySelector('button.on');
				const inactive = group.querySelector('button:not(.on)');
				if (!active || !inactive) continue;
				const activeStyle = getComputedStyle(active);
				const inactiveStyle = getComputedStyle(inactive);
				const groupStyle = getComputedStyle(group);
				const activeBg = toRgba(activeStyle.backgroundColor);
				const activeFg = toRgba(activeStyle.color);
				const inactiveBg = toRgba(inactiveStyle.backgroundColor);
				const trackBg = inactiveBg[3] > 0.5 ? inactiveBg : toRgba(groupStyle.backgroundColor);
				const bgVsTrack = ratio(activeBg, trackBg);
				const fgVsBg = ratio(activeFg, activeBg);
				if (activeBg[3] < 0.99 || activeStyle.backgroundColor === inactiveStyle.backgroundColor || bgVsTrack < 3 || fgVsBg < 3) {
					bad.push({ label: group.getAttribute('aria-label'), bgVsTrack, fgVsBg, active: activeStyle.backgroundColor, inactive: inactiveStyle.backgroundColor });
				}
			}
			return bad;
		});
		assert.deepEqual(contrastCheck, [], `阅读设置分段按钮选中态对比度不足(${colorScheme})`);

		// 滚动 .settings 时，.panel-head 保持固定在面板顶部且关闭按钮可命中。
		const pinned = await client.evaluate(() => {
			const settings = document.querySelector('.panel .settings');
			const head = document.querySelector('.panel .panel-head');
			const closeBtn = head.querySelector('[aria-label="关闭"]');
			const beforeTop = head.getBoundingClientRect().top;
			const scrollable = settings.scrollHeight > settings.clientHeight;
			settings.scrollTop = settings.scrollHeight;
			const scrolled = settings.scrollTop;
			const afterRect = head.getBoundingClientRect();
			const closeRect = closeBtn.getBoundingClientRect();
			const hit = document.elementFromPoint(
				(closeRect.left + closeRect.right) / 2,
				(closeRect.top + closeRect.bottom) / 2
			);
			settings.scrollTop = 0;
			return {
				scrollable,
				scrolled,
				beforeTop,
				afterTop: afterRect.top,
				visible: closeBtn.checkVisibility({ checkOpacity: true }),
				hittable: closeBtn.contains(hit)
			};
		});
		assert.equal(pinned.scrollable, true, `320px/125%(${colorScheme})下设置列表应可滚动`);
		assert.ok(pinned.scrolled > 0);
		assert.ok(pinned.afterTop >= 0 && Math.abs(pinned.afterTop - pinned.beforeTop) <= 1, '滚动设置列表时 .panel-head 未保持固定');
		assert.equal(pinned.visible && pinned.hittable, true, '滚动设置列表后关闭按钮应保持可见可点击');
	}
	// 验证更改设备默认「书本方向」后，单本「这本书」的「跟随」说明实时同步更新。
	await deviceSettings.getByRole('group', { name: '书本方向' }).getByRole('button', { name: '左→右', exact: true }).tap();
	assert.match(
		await bookSettings.getByRole('group', { name: '书本方向' }).locator('..').locator('.setting-hint').innerText(),
		/“跟随”当前为左→右/
	);
	await deviceSettings.getByRole('group', { name: '书本方向' }).getByRole('button', { name: '右→左', exact: true }).tap();
	assert.match(
		await bookSettings.getByRole('group', { name: '书本方向' }).locator('..').locator('.setting-hint').innerText(),
		/“跟随”当前为右→左/
	);
	await client.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
	await client.waitForFunction(() => document.documentElement.style.colorScheme === 'dark');

	const turnDirection = client.getByRole('group', { name: '翻页方向' });
	await turnDirection.getByRole('button', { name: '点左侧 / 右滑', exact: true }).waitFor();
	await turnDirection.getByRole('button', { name: '点右侧 / 左滑', exact: true }).tap();
	await client.setViewportSize({ width: 390, height: 844 });
	await client.evaluate(() => { document.documentElement.style.fontSize = '100%'; });

	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await client.locator('.panel').waitFor({ state: 'detached' });

	// 书本方向仍为右→左、翻页方向为左→右：点右侧前进，从 3·右 到 3·左；点左侧退回 3·右。
	await waitCounter('3·右 / 4');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter('3·左 / 4');
	assert.equal(await client.locator('img.page.split:not(.right-half)').count(), 1);
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter('3·右 / 4');

	// 单页临时「整页」切换：当前页合回整张，点右侧直接翻到第4页；退回第3页自动恢复拆分。
	await splitBtn.tap();
	await waitCounter('3 / 4');
	assert.equal(await client.locator('img.page.split').count(), 0);
	assert.equal((await splitBtn.innerText()).trim(), '拆开');
	assert.equal(await splitBtn.getAttribute('aria-pressed'), 'true');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter('4 / 4');
	assert.equal(await splitBtn.count(), 0);
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter('3·左 / 4');
	assert.equal((await splitBtn.innerText()).trim(), '整页');

	// 单本覆盖：把这本书的书本方向改为左→右，验证先左后右；再关掉这本书的竖屏拆跨页，刷新后仍保留且不影响另一本书。
	await client.locator('.top [aria-label="阅读设置"]').tap();
	await bookSettings.getByRole('group', { name: '书本方向' }).getByRole('button', { name: '左→右', exact: true }).tap();
	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await client.locator('.panel').waitFor({ state: 'detached' });
	await waitCounter('3·左 / 4');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter('3·右 / 4');

	await client.locator('.top [aria-label="阅读设置"]').tap();
	await bookSettings.getByRole('group', { name: '竖屏拆跨页' }).getByRole('button', { name: '关', exact: true }).tap();
	await waitCounter('3 / 4');
	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await client.locator('.panel').waitFor({ state: 'detached' });
	assert.equal(await splitBtn.count(), 0);

	await client.reload();
	await client.locator('.paged').waitFor();
	assert.equal((await counterText()).trim(), '3 / 4');
	assert.equal(await splitBtn.count(), 0);

	// 打开另一本书：遵循设备默认（书本方向=右→左、竖屏拆跨页=自动、翻页方向=左→右）。
	await client.goto(`${origin}/a/${bookB.id}/read`);
	await client.locator('.paged').waitFor();
	await waitCounter('1·右 / 2');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter('1·左 / 2');

	// 全屏底栏滑块（320px + 125% 浅色主题）：在拆跨页（1·右 / 2）上验证 input 实时预览、拖回原页后
	// pointerup 立刻清除 scrubPage（从 1 / 2 恢复 1·右 / 2）以及 pointercancel 还原滑块，均不卡死后续翻页。
	await client.setViewportSize({ width: 320, height: 844 });
	await client.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' });
	await client.goto(`${origin}/a/${bookB.id}/read?page=0`);
	await client.waitForFunction(() => document.documentElement.style.colorScheme === 'light');
	await client.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	await client.locator('.paged').waitFor();
	await waitCounter('1·右 / 2');
	await client.locator('.top [aria-label="全屏"]').tap();
	await client.locator('.top').waitFor({ state: 'detached' });
	await client.locator('.paged').tap({ position: { x: 160, y: 400 } });
	const bar = client.locator('footer.bar');
	const range = bar.locator('input[type="range"]');
	const barCounter = bar.locator('.counter');
	await range.waitFor();
	assert.equal((await barCounter.innerText()).trim(), '1·右 / 2');
	assert.ok(await bar.evaluate((el) => el.scrollWidth <= el.clientWidth + 1), '全屏底栏在 320px/125% 下出现横向溢出');

	// 1) input 实时预览目标页（不翻页）；拖回 current（0）后松手前显示 1 / 2，pointerup 后立刻清除 scrubPage 恢复 1·右 / 2。
	await range.evaluate((el) => {
		el.value = '1';
		el.dispatchEvent(new Event('input', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '2 / 2');
	assert.equal(new URL(client.url()).searchParams.get('page'), '0');
	await range.evaluate((el) => {
		el.value = '0';
		el.dispatchEvent(new Event('input', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '1 / 2', '松手前 scrubPage=0 应覆盖拆跨页标签 1·右');
	await range.evaluate((el) => {
		el.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '1·右 / 2', '拖回原页后 pointerup 应立刻清除 scrubPage');
	await client.locator('.paged').tap({ position: { x: 280, y: 400 } });
	await client.waitForURL('**?page=0&half=2');
	await client.waitForFunction(() =>
		document.querySelector('footer.bar .counter')?.textContent?.trim() === '1·左 / 2' &&
		document.querySelector('footer.bar input[type="range"]')?.value === '0'
	);

	// 2) input 预览后再触发 pointercancel，清除 scrubPage 并还原滑块，随后翻到第 2 页正常更新。
	await range.evaluate((el) => {
		el.value = '1';
		el.dispatchEvent(new Event('input', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '2 / 2');
	await range.evaluate((el) => {
		el.dispatchEvent(new PointerEvent('pointercancel', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '1·左 / 2');
	assert.equal(await range.inputValue(), '0');
	await client.locator('.paged').tap({ position: { x: 280, y: 400 } });
	await client.waitForURL('**?page=1');
	await client.waitForFunction(() =>
		document.querySelector('footer.bar .counter')?.textContent?.trim() === '2 / 2' &&
		document.querySelector('footer.bar input[type="range"]')?.value === '1'
	);
	await bar.locator('[aria-label="退出全屏"]').tap();
	await client.locator('.top').waitFor();
	assert.equal(await bar.count(), 0);
}

async function checkRound2UiRegressions(browser, t) {
	const root = await mkdtemp(tmpdir() + '/shuku-r2-ui-');
	const helper = await browser.newPage(mobile);
	const png = await helper.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 400;
		canvas.height = 600;
		return canvas.toDataURL().split(',')[1];
	});
	await helper.close();

	const makeFolder = async (rel, pages = 3) => {
		const dir = `${root}/books/${rel}`;
		await mkdir(dir, { recursive: true });
		for (let i = 0; i < pages; i++) await writeFile(`${dir}/${i}.png`, png, 'base64');
	};
	await Promise.all([
		...[1, 2, 3, 4, 5].map((n) => makeFolder(`测试系列/VOL_${n}`, 2)),
		makeFolder('A_在读单本', 4),
		makeFolder('B_未读单本', 3)
	]);

	const settingsPath = `${root}/settings.json`;
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const origin = await startLibrary(t, [
		'--data-dir', `${root}/data`,
		'--content-dir', `${root}/books`,
		'--settings', settingsPath
	]);
	const api = async (path, init) => {
		const response = await fetch(origin + path, init);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const grouped = await api('/api/search?sort=title&group=series');
	const readingBook = grouped.items.find((item) => item.title === 'A_在读单本');
	const unreadBook = grouped.items.find((item) => item.title === 'B_未读单本');
	assert.ok(readingBook && unreadBook);
	await api(`/api/archives/${readingBook.id}/progress`, {
		method: 'PUT',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ page: 1, client_time: 1000 })
	});

	// 1. P0-1：390×844 触屏下旋转 90° 后打开详情面板，.panel-head 与 .panel-close 须完全在视口内且可点关闭。
	const touchCtx = await browser.newContext({
		...mobile,
		isMobile: true,
		serviceWorkers: 'block',
		reducedMotion: 'reduce'
	});
	t.after(() => touchCtx.close());
	const page = await touchCtx.newPage();
	await page.goto(`${origin}/a/${readingBook.id}/read`);
	await page.locator('.paged').waitFor();
	const rotateBtn = page.locator('.top [aria-label="把页面转 90 度"]');
	await rotateBtn.waitFor();
	await rotateBtn.tap();
	await page.locator('.reader.rotated').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.locator('.panel.wide').waitFor();
	const rotatedPanel = await page.evaluate(() => {
		const inside = (rect) =>
			rect.width > 0 &&
			rect.height > 0 &&
			rect.left >= -1 &&
			rect.right <= innerWidth + 1 &&
			rect.top >= -1 &&
			rect.bottom <= innerHeight + 1;
		const head = document.querySelector('.panel.wide .panel-head');
		const close = document.querySelector('.panel.wide .panel-close');
		const headRect = head.getBoundingClientRect();
		const closeRect = close.getBoundingClientRect();
		const hit = document.elementFromPoint(
			(closeRect.left + closeRect.right) / 2,
			(closeRect.top + closeRect.bottom) / 2
		);
		return {
			headInside: inside(headRect),
			closeInside: inside(closeRect),
			closeHittable: close.contains(hit),
			headRect: { left: headRect.left, right: headRect.right, top: headRect.top, bottom: headRect.bottom },
			closeRect: { left: closeRect.left, right: closeRect.right, top: closeRect.top, bottom: closeRect.bottom }
		};
	});
	assert.equal(rotatedPanel.headInside, true, `旋转后详情 .panel-head 溢出视口: ${JSON.stringify(rotatedPanel.headRect)}`);
	assert.equal(rotatedPanel.closeInside, true, `旋转后详情 .panel-close 溢出视口: ${JSON.stringify(rotatedPanel.closeRect)}`);
	assert.equal(rotatedPanel.closeHittable, true, '旋转后详情关闭按钮不可点击');
	await page.locator('.panel.wide .panel-close').tap();
	await page.locator('.panel').waitFor({ state: 'detached' });

	// 2. P0-2：手机批量模式下选中书并设置操作后，「应用」按钮背景须为 --accent（非透明）。
	await page.goto(origin);
	await page.locator('main.grid .card').first().waitFor();
	await page.locator('.controls [aria-label="批量操作"]').tap();
	await page.locator('.batch-form .bar.compact').waitFor();
	await page.locator(`main.grid .card[data-id="${unreadBook.id}"]`).tap();
	await page.locator('.batch-form .ops-trigger').tap();
	await page.locator('.batch-sheet').waitFor();
	await page.locator('.batch-sheet select[aria-label="读完标记"]').selectOption('true');
	await page.locator('.batch-sheet [aria-label="关闭操作面板"]').tap();
	await page.locator('.batch-sheet').waitFor({ state: 'detached' });
	const applyBtn = page.locator('.batch-form .bar.compact button[type="submit"]');
	assert.equal(await applyBtn.isDisabled(), false, '设置操作后手机批量「应用」按钮应可用');
	// .btn 的 background-color 有 120ms 过渡，等禁用态过渡完成后再校验终态颜色。
	await page.waitForFunction(() => {
		const btn = document.querySelector('.batch-form .bar.compact button[type="submit"]');
		const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim();
		if (!btn || !accent) return false;
		const probe = document.createElement('span');
		probe.style.backgroundColor = accent;
		document.body.append(probe);
		const expectedBg = getComputedStyle(probe).backgroundColor;
		probe.remove();
		return getComputedStyle(btn).backgroundColor === expectedBg;
	}, null, { timeout: 3000 });
	const applyStyle = await applyBtn.evaluate((btn) => {
		const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim();
		const probe = document.createElement('span');
		probe.style.backgroundColor = accent;
		document.body.append(probe);
		const expectedBg = getComputedStyle(probe).backgroundColor;
		probe.remove();
		return {
			bg: getComputedStyle(btn).backgroundColor,
			expectedBg
		};
	});
	assert.notEqual(applyStyle.bg, 'rgba(0, 0, 0, 0)', '手机批量「应用」按钮不应透明');
	assert.equal(applyStyle.bg, applyStyle.expectedBg, '手机批量「应用」按钮应使用 --accent 主色填充');
	await page.locator('.batch-form .bar.compact button', { hasText: '取消' }).tap();
	await page.locator('.batch-form').waitFor({ state: 'detached' });

	// 3. P0-3：浅色主题下网格 .badge-cover.pages 为白色且字号等于 .badge-cover，列表 .row > .pages 保持 muted。
	await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' });
	await page.waitForFunction(() => document.documentElement.style.colorScheme === 'light');
	await page.locator('main.grid .card .badge-cover.pages').first().waitFor();
	const gridBadge = await page.evaluate(() => {
		const badge = document.querySelector('main.grid .card .badge-cover.pages');
		const probe = document.createElement('span');
		probe.className = 'badge-cover';
		probe.textContent = '0P';
		document.body.append(probe);
		const badgeStyle = getComputedStyle(badge);
		const probeStyle = getComputedStyle(probe);
		const res = {
			color: badgeStyle.color,
			fontSize: badgeStyle.fontSize,
			expectedColor: probeStyle.color,
			expectedFontSize: probeStyle.fontSize
		};
		probe.remove();
		return res;
	});
	assert.equal(gridBadge.color, 'rgb(255, 255, 255)', '浅色主题下网格页数角标须保持白色');
	assert.equal(gridBadge.color, gridBadge.expectedColor);
	assert.equal(gridBadge.fontSize, gridBadge.expectedFontSize, '网格页数角标字号须与 .badge-cover 一致');

	await page.locator('.controls [aria-label="列表视图"]').tap();
	await page.locator('main.list .row > .pages').first().waitFor();
	const listPages = await page.evaluate(() => {
		const el = document.querySelector('main.list .row > .pages');
		const muted = getComputedStyle(document.documentElement).getPropertyValue('--muted').trim();
		const probe = document.createElement('span');
		probe.style.color = muted;
		document.body.append(probe);
		const expectedMuted = getComputedStyle(probe).color;
		probe.remove();
		return { color: getComputedStyle(el).color, expectedMuted };
	});
	assert.equal(listPages.color, listPages.expectedMuted, '列表视图 .row > .pages 须保持 --muted 颜色');

	// 4. P0-4：320px 列表视图下 .pages、.added、.reading 互不相交且不越出 .row。
	await page.setViewportSize({ width: 320, height: 844 });
	await page.waitForFunction(() => innerWidth === 320);
	const list320 = await page.evaluate(() => {
		const rows = [...document.querySelectorAll('main.list .row')];
		const failures = [];
		const intersects = (a, b) =>
			!(a.right <= b.left + 0.5 || b.right <= a.left + 0.5 || a.bottom <= b.top + 0.5 || b.bottom <= a.top + 0.5);
		let readingChecked = 0;
		for (const row of rows) {
			const rowRect = row.getBoundingClientRect();
			if (row.scrollWidth > row.clientWidth + 1) {
				failures.push({ id: row.dataset.id, issue: 'row-overflow', diff: row.scrollWidth - row.clientWidth });
			}
			const cols = [
				['pages', row.querySelector(':scope > .pages')],
				['added', row.querySelector(':scope > .added')],
				['reading', row.querySelector(':scope > .reading')]
			];
			const boxes = [];
			for (const [name, el] of cols) {
				if (!el) continue;
				const r = el.getBoundingClientRect();
				if (name !== 'reading' && (r.width <= 0 || r.height <= 0)) {
					failures.push({ id: row.dataset.id, issue: `${name}-hidden` });
					continue;
				}
				if (r.width <= 0 || r.height <= 0) continue;
				if (name === 'reading') readingChecked += 1;
				if (
					r.left < rowRect.left - 1 ||
					r.right > rowRect.right + 1 ||
					r.top < rowRect.top - 1 ||
					r.bottom > rowRect.bottom + 1
				) {
					failures.push({ id: row.dataset.id, issue: `${name}-outside-row`, r, rowRect });
				}
				boxes.push([name, r]);
			}
			for (let i = 0; i < boxes.length; i++) {
				for (let j = i + 1; j < boxes.length; j++) {
					if (intersects(boxes[i][1], boxes[j][1])) {
						failures.push({
							id: row.dataset.id,
							issue: `${boxes[i][0]}-intersects-${boxes[j][0]}`,
							a: boxes[i][1],
							b: boxes[j][1]
						});
					}
				}
			}
		}
		return {
			rowCount: rows.length,
			readingChecked,
			pageOverflow: document.documentElement.scrollWidth - innerWidth,
			failures
		};
	});
	assert.equal(list320.rowCount, 3, '应渲染系列行与两本单本行');
	assert.equal(list320.readingChecked, 2, '两本单本行的 .reading 应均参与几何检查');
	assert.ok(list320.pageOverflow <= 1, `320px 列表页面出现横向溢出: ${list320.pageOverflow}px`);
	assert.deepEqual(list320.failures, [], '320px 列表视图列不应重叠或越出 .row');
}

async function checkTopScrubber(browser, t) {
	const root = await mkdtemp(tmpdir() + '/shuku-top-scrub-');
	const helper = await browser.newPage(mobile);
	const makePagePng = (width, height, label, bg) =>
		helper.evaluate(({ width, height, label, bg }) => {
			const canvas = document.createElement('canvas');
			canvas.width = width;
			canvas.height = height;
			const ctx = canvas.getContext('2d');
			ctx.fillStyle = bg;
			ctx.fillRect(0, 0, width, height);
			ctx.fillStyle = '#111';
			ctx.font = 'bold 48px sans-serif';
			ctx.fillText(label, 30, 80);
			return canvas.toDataURL().split(',')[1];
		}, { width, height, label, bg });

	const makeBook = async (name, count, width, height) => {
		const dir = `${root}/books/${name}`;
		await mkdir(dir, { recursive: true });
		for (let i = 0; i < count; i++) {
			const hue = (i * 42) % 360;
			const png = await makePagePng(width, height, `P${i + 1}`, `hsl(${hue}, 40%, 82%)`);
			await writeFile(`${dir}/${String(i).padStart(2, '0')}.png`, png, 'base64');
		}
	};
	await makeBook('A_多页漫画', 8, 400, 600);
	await makeBook('B_竖屏条漫', 6, 400, 1200);
	await makeBook('C_单页图', 1, 400, 600);
	await helper.close();

	const origin = await startLibrary(t, ['--data-dir', `${root}/data`, '--content-dir', `${root}/books`]);
	const api = async (path) => {
		const response = await fetch(origin + path);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const { items } = await api('/api/search?sort=title');
	const manga = items.find((item) => item.title === 'A_多页漫画');
	const webtoon = items.find((item) => item.title === 'B_竖屏条漫');
	const single = items.find((item) => item.title === 'C_单页图');
	assert.ok(manga && webtoon && single);

	const touchCtx = await browser.newContext({
		...mobile,
		isMobile: true,
		serviceWorkers: 'block',
		reducedMotion: 'reduce'
	});
	t.after(() => touchCtx.close());
	const page = await touchCtx.newPage();
	const cdp = await touchCtx.newCDPSession(page);
	let touchClock = Date.now() / 1000;
	const touch = async (type, x, y, id = 1) => {
		// Advance monotonic timestamps so instant move->end doesn't trigger a synthetic Blink fling
		// whose fling-stop gesture swallows the following tap().
		touchClock += type === 'touchEnd' ? 0.25 : 0.08;
		await cdp.send('Input.dispatchTouchEvent', {
			type,
			timestamp: touchClock,
			touchPoints: type === 'touchEnd' || type === 'touchCancel' ? [] : [{ x, y, id }]
		});
	};
	const waitCounter = (expected) =>
		page.waitForFunction(
			(value) => document.querySelector('.top .counter')?.textContent?.trim() === value,
			expected
		);

	// 1) 单页书保持静态 .top-progress，不渲染交互式滑块。
	await page.goto(`${origin}/a/${single.id}/read`);
	await page.locator('.paged').waitFor();
	assert.equal(await page.locator('.top .top-progress').count(), 1);
	assert.equal(await page.locator('.top .top-scrubber[role="slider"]').count(), 0);

	// 2) 非全屏默认 RTL 翻页模式（390×844）：触摸拖动顶部滑块向左前进，验证实时页码、
	//    .scrub-preview 位于顶栏下方且完全在视口内、150ms 后加载缩略图、pointerup 跳转、pointercancel 取消不跳页。
	await page.goto(`${origin}/a/${manga.id}/read?page=0`);
	await page.locator('.paged').waitFor();
	await waitCounter('1 / 8');

	const topMetrics = await page.evaluate(() => {
		const scrubber = document.querySelector('.top .top-scrubber');
		const header = document.querySelector('header.top');
		const buttons = [...header.querySelectorAll('a.bar-button, button')].filter((el) =>
			el.checkVisibility({ checkOpacity: true })
		);
		const sRect = scrubber.getBoundingClientRect();
		const blocked = [];
		for (const btn of buttons) {
			const r = btn.getBoundingClientRect();
			const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
			if (!btn.contains(hit) || sRect.top < r.bottom - 0.5) {
				blocked.push({ label: btn.getAttribute('aria-label'), btnBottom: r.bottom, scrubTop: sRect.top });
			}
		}
		return {
			touchAction: getComputedStyle(scrubber).touchAction,
			role: scrubber.getAttribute('role'),
			valuemin: scrubber.getAttribute('aria-valuemin'),
			valuemax: scrubber.getAttribute('aria-valuemax'),
			valuenow: scrubber.getAttribute('aria-valuenow'),
			sRect: { left: sRect.left, right: sRect.right, top: sRect.top, bottom: sRect.bottom, width: sRect.width, height: sRect.height },
			hBottom: header.getBoundingClientRect().bottom,
			blocked
		};
	});
	assert.equal(topMetrics.touchAction, 'none');
	assert.equal(topMetrics.role, 'slider');
	assert.equal(topMetrics.valuemin, '1');
	assert.equal(topMetrics.valuemax, '8');
	assert.equal(topMetrics.valuenow, '1');
	assert.deepEqual(topMetrics.blocked, [], '顶部滑块热区不得遮挡或覆盖 .top 内任何按钮');

	const scrubY = topMetrics.sRect.top + topMetrics.sRect.height * 0.6;
	const rtlStartX = topMetrics.sRect.left + topMetrics.sRect.width * 0.92;
	// RTL：x ≈ 2/7 对应 progress = 5/7 -> page index 5（第 6 页）；故意向下偏移手指验证 pointer capture。
	const rtlTargetX = topMetrics.sRect.left + topMetrics.sRect.width * (2 / 7);
	await touch('touchStart', rtlStartX, scrubY);
	await touch('touchMove', rtlTargetX, scrubY + 60);
	await waitCounter('6 / 8');
	assert.equal(new URL(page.url()).searchParams.get('page'), '0', '拖动松手前不得提前跳页');
	await page.locator('.top-scrubber .scrub-preview .scrub-thumb').waitFor();
	const rtlPreview = await page.evaluate(() => {
		const header = document.querySelector('header.top').getBoundingClientRect();
		const preview = document.querySelector('.top-scrubber .scrub-preview');
		const rect = preview.getBoundingClientRect();
		return {
			text: preview.querySelector('.scrub-label')?.textContent?.trim(),
			belowHeader: rect.top >= header.bottom - 1,
			insideViewport:
				rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight,
			rect: { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom }
		};
	});
	assert.equal(rtlPreview.text, '第 6 页');
	assert.equal(rtlPreview.belowHeader, true, `顶部预览泡应在顶栏下方: ${JSON.stringify(rtlPreview.rect)}`);
	assert.equal(rtlPreview.insideViewport, true, `顶部预览泡应完全在视口内: ${JSON.stringify(rtlPreview.rect)}`);
	await touch('touchEnd', rtlTargetX, scrubY + 60);
	await page.waitForURL('**?page=5');
	await waitCounter('6 / 8');
	assert.equal(await page.locator('.top-scrubber .scrub-preview').count(), 0);

	// 2b) pointercancel：拖动到其他页后触发 touchCancel，须清除预览并恢复原页码而不跳转。
	const cancelX = topMetrics.sRect.left + topMetrics.sRect.width * (6 / 7);
	await touch('touchStart', rtlTargetX, scrubY);
	await touch('touchMove', cancelX, scrubY + 30);
	await waitCounter('2 / 8');
	await touch('touchCancel', cancelX, scrubY + 30);
	await waitCounter('6 / 8');
	assert.equal(new URL(page.url()).searchParams.get('page'), '5');
	assert.equal(await page.locator('.top-scrubber .scrub-preview').count(), 0);

	// 2c) 键盘操作：聚焦滑块后按 ArrowLeft（RTL 下为前进 1 页）仅跳 1 页不双跳，Home 回首页，Escape 失焦。
	const slider = page.locator('.top .top-scrubber');
	await slider.focus();
	await page.keyboard.press('ArrowLeft');
	await page.waitForURL('**?page=6');
	await waitCounter('7 / 8');
	await page.keyboard.press('Home');
	await page.waitForURL('**?page=0');
	await waitCounter('1 / 8');
	await page.keyboard.press('Escape');
	assert.equal(await page.evaluate(() => document.activeElement?.classList.contains('top-scrubber')), false);

	// 3) 90° 旋转模式（.reader.rotated）：沿屏幕 Y 轴拖动顶部滑块（RTL 向上滑动前进），预览泡须完整留在视口内。
	await page.locator('.top [aria-label="把页面转 90 度"]').tap();
	await page.locator('.reader.rotated').waitFor();
	const rotRect = await page.locator('.top .top-scrubber').evaluate((el) => {
		const r = el.getBoundingClientRect();
		return { left: r.left, top: r.top, width: r.width, height: r.height };
	});
	assert.ok(rotRect.height > rotRect.width * 5, `旋转后顶部滑块应沿屏幕纵轴排布: ${JSON.stringify(rotRect)}`);
	const rotX = rotRect.left + rotRect.width / 2;
	const rotStartY = rotRect.top + rotRect.height * 0.9;
	// RTL 旋转模式（横屏双页 [0],[1,2],[3,4],[5,6],[7]）：screenY = top + height * (3/7) -> page 4（第 5 页），
	// 松手跳转落到包含第 5 页的对页 [3, 4]（?page=3，显示 4-5 / 8）。
	const rotTargetY = rotRect.top + rotRect.height * (3 / 7);
	await touch('touchStart', rotX, rotStartY);
	await touch('touchMove', rotX - 40, rotTargetY);
	await waitCounter('5 / 8');
	await page.locator('.top-scrubber .scrub-preview .scrub-thumb').waitFor();
	const rotPreview = await page.evaluate(() => {
		const r = document.querySelector('.top-scrubber .scrub-preview').getBoundingClientRect();
		return {
			inside: r.left >= -1 && r.right <= innerWidth + 1 && r.top >= -1 && r.bottom <= innerHeight + 1,
			rect: { left: r.left, right: r.right, top: r.top, bottom: r.bottom }
		};
	});
	assert.equal(rotPreview.inside, true, `旋转模式下顶部预览泡溢出视口: ${JSON.stringify(rotPreview.rect)}`);
	await touch('touchEnd', rotX - 40, rotTargetY);
	await page.waitForURL('**?page=3');
	await waitCounter('4-5 / 8');

	// 3b) 旋转模式下的全屏底栏滑块：沿屏幕 Y 轴拖动并验证 touch-action: none。
	await page.locator('.top [aria-label="全屏"]').tap();
	await page.locator('.top').waitFor({ state: 'detached' });
	await page.locator('.paged').tap();
	const barRange = page.locator('footer.bar input[type="range"]');
	await barRange.waitFor();
	const barMetrics = await page.evaluate(() => {
		const wrap = document.querySelector('footer.bar .scrubber-wrap');
		const input = document.querySelector('footer.bar input[type="range"]');
		const r = input.getBoundingClientRect();
		return {
			wrapTouch: getComputedStyle(wrap).touchAction,
			inputTouch: getComputedStyle(input).touchAction,
			rect: { left: r.left, top: r.top, width: r.width, height: r.height }
		};
	});
	assert.equal(barMetrics.wrapTouch, 'none');
	assert.equal(barMetrics.inputTouch, 'none');
	const barX = barMetrics.rect.left + barMetrics.rect.width / 2;
	// RTL 旋转全屏滑块：raw = 1/7 -> progress = 6/7 -> page 6（第 7 页），落到对页 [5, 6]（?page=5）。
	const barTargetY = barMetrics.rect.top + barMetrics.rect.height * (1 / 7);
	await touch('touchStart', barX, barMetrics.rect.top + barMetrics.rect.height * 0.5);
	await touch('touchMove', barX, barTargetY);
	await page.waitForFunction(() => document.querySelector('footer.bar .counter')?.textContent?.trim() === '7 / 8');
	await touch('touchEnd', barX, barTargetY);
	await page.waitForURL('**?page=5');
	await page.waitForFunction(() => document.querySelector('footer.bar .counter')?.textContent?.trim() === '6-7 / 8');
	await page.locator('footer.bar [aria-label="退出全屏"]').tap();
	await page.locator('.top').waitFor();
	await page.locator('.top [aria-label="把页面转 90 度"]').tap();
	await page.locator('.reader.rotated').waitFor({ state: 'detached' });

	// 4) 切换为 LTR 翻页方向：向右拖动前进，确认页面跳转方向翻转。
	await page.locator('.top [aria-label="阅读设置"]').tap();
	await page.getByRole('group', { name: '翻页方向' }).getByRole('button', { name: '点右侧 / 左滑', exact: true }).tap();
	await page.locator('.panel-head [aria-label="关闭"]').tap();
	await page.locator('.panel').waitFor({ state: 'detached' });
	const ltrRect = await page.locator('.top .top-scrubber').evaluate((el) => {
		const r = el.getBoundingClientRect();
		return { left: r.left, top: r.top, width: r.width, height: r.height };
	});
	const ltrY = ltrRect.top + ltrRect.height * 0.6;
	// LTR：raw = 2/7 -> page 2（第 3 页）
	const ltrTargetX = ltrRect.left + ltrRect.width * (2 / 7);
	await touch('touchStart', ltrRect.left + ltrRect.width * 0.9, ltrY);
	await touch('touchMove', ltrTargetX, ltrY + 40);
	await waitCounter('3 / 8');
	await touch('touchEnd', ltrTargetX, ltrY + 40);
	await page.waitForURL('**?page=2');
	await waitCounter('3 / 8');

	// 5) 滚动（条漫）模式：顶部滑块固定为 LTR，拖动并松手跳转到目标页。
	await page.goto(`${origin}/a/${webtoon.id}/read?page=0`);
	await page.locator('.scroll').waitFor();
	await waitCounter('1 / 6');
	const scrollRect = await page.locator('.top .top-scrubber').evaluate((el) => {
		const r = el.getBoundingClientRect();
		return { left: r.left, top: r.top, width: r.width, height: r.height };
	});
	assert.equal(await page.locator('.top .top-scrubber.rtl').count(), 0, '滚动模式顶部滑块应为 LTR');
	const scrollY = scrollRect.top + scrollRect.height * 0.6;
	// LTR 6 页：raw = 4/5 -> page 4（第 5 页）
	const scrollTargetX = scrollRect.left + scrollRect.width * (4 / 5);
	await touch('touchStart', scrollRect.left + 12, scrollY);
	await touch('touchMove', scrollTargetX, scrollY + 35);
	await waitCounter('5 / 6');
	await touch('touchEnd', scrollTargetX, scrollY + 35);
	await page.waitForURL('**?page=4');
	await waitCounter('5 / 6');
}
