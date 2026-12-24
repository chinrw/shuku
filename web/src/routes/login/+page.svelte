<script lang="ts">
	// 打开了“网页端也需要令牌”以后，没登录的设备会转到这里。令牌在控制台的设置页或者
	// 用命令行 `shuku token create <设备名>` 新建。桌面和 Android 客户端打开服务器时也经过
	// 这里，令牌在地址的片段里，自动登录。
	import { goto, replaceState } from '$app/navigation';
	import { page } from '$app/state';
	import { ApiError } from '#lib/api.ts';
	import { login } from '#lib/auth.ts';
	import { handoffToken, serverListHref } from '#lib/nativeApp.ts';
	import { safeNext } from '#lib/url.ts';
	import { onMount } from 'svelte';

	let token = $state('');
	let busy = $state(false);
	let error = $state('');
	// 客户端里令牌失效时停在这里，要能回到服务器列表换令牌或者换服务器。
	const serverList = serverListHref(`${page.url.origin}/`);

	/** 只回到本站的路径，`next` 是地址栏里的参数，不能让它把人带到别的网站。 */
	function target() {
		return safeNext(page.url.searchParams.get('next'), page.url.origin);
	}

	onMount(() => {
		// 只在客户端里接受。浏览器里别人发来的 /login#token=… 链接不能悄悄把这台设备登录成
		// 别的设备。
		const handed = window.shukuApp ? handoffToken(page.url.hash) : null;
		if (handed === null) return;
		// 令牌不留在地址栏和历史记录里。
		replaceState(page.url.pathname + page.url.search, page.state);
		token = handed;
		void submit();
	});

	async function submit(event?: SubmitEvent) {
		event?.preventDefault();
		if (busy) return;
		const trimmed = token.trim();
		if (!trimmed) {
			error = '请输入令牌';
			return;
		}
		busy = true;
		error = '';
		try {
			await login(trimmed);
			await goto(target(), { replace: true, refreshAll: true });
		} catch (cause) {
			error = cause instanceof ApiError ? cause.message : '网络错误';
		} finally {
			busy = false;
		}
	}
</script>

<svelte:head>
	<title>登录 · Shuku</title>
</svelte:head>

<main>
	<form class="card" onsubmit={submit}>
		<div class="brand">
			<img class="mark" src="/icon-192.png" alt="" width="40" height="40" />
			<h1>Shuku <span class="sep" aria-hidden="true">·</span> 书库</h1>
		</div>
		<p class="hint">
			这个书库需要设备令牌。在已经登录的设备上打开控制台的设置页新建一个，或者在服务器上运行
			<code>shuku token create 设备名</code>。
		</p>
		<input
			class="input-box token-input"
			bind:value={token}
			oninput={() => {
				if (error) error = '';
			}}
			placeholder="shuku_…"
			aria-label="设备令牌"
			aria-invalid={error ? 'true' : undefined}
			autocomplete="off"
			spellcheck="false"
		/>
		<button class="btn primary submit" type="submit" disabled={busy}>
			{busy ? '正在登录…' : '登录'}
		</button>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		{#if serverList}<a class="back" href={serverList}>返回服务器列表</a>{/if}
	</form>
</main>

<style>
	main {
		display: grid;
		place-items: center;
		min-height: 100dvh;
		padding: 1rem;
	}

	.card {
		display: grid;
		gap: 1rem;
		width: min(26rem, 100%);
		padding: 1.5rem 1.75rem;
		border: 1px solid var(--border);
		border-radius: var(--r-md);
		background: var(--surface);
		box-shadow: var(--shadow-pop);
	}

	.brand {
		display: flex;
		align-items: center;
		gap: 0.75rem;
	}

	.mark {
		display: block;
		flex: none;
		width: 40px;
		height: 40px;
		border-radius: var(--r-md);
	}

	h1 {
		margin: 0;
		font-family: var(--font-serif);
		font-size: var(--fs-xl);
		font-weight: 600;
		letter-spacing: 0.02em;
		line-height: 1.25;
	}

	.sep {
		margin-inline: 0;
		color: var(--muted);
		font-weight: 400;
	}

	.hint {
		margin: 0;
		color: var(--muted);
		font-size: var(--fs-sm);
		line-height: 1.65;
	}

	code {
		display: inline-block;
		max-width: 100%;
		overflow-x: auto;
		vertical-align: bottom;
		padding: 0.06rem 0.4rem;
		border: 1px solid var(--border);
		border-radius: var(--r-xs);
		background: var(--sunken);
		color: var(--fg);
		font-family: var(--font-mono);
		font-size: var(--fs-xs);
		white-space: nowrap;
	}

	.token-input {
		min-height: 2.6rem;
		padding: 0 0.75rem;
		font-family: var(--font-mono);
		font-size: var(--fs-sm);
	}

	.submit {
		justify-content: center;
		width: 100%;
		min-height: 2.6rem;
		font-weight: 600;
	}

	.error {
		margin: 0;
		color: var(--danger);
		font-size: var(--fs-sm);
	}

	.back {
		justify-self: center;
		color: var(--link);
		font-size: var(--fs-sm);
		text-decoration: none;
	}

	@media (hover: hover) {
		.back:hover {
			text-decoration: underline;
		}
	}
</style>
