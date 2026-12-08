/**
 * 来源 URL 来自 LRR 的标签，内容由抓取插件写入，不可信。
 * 只有 http 和 https 能做成链接，否则 `javascript:` 之类的值会在点击时执行。
 */
export function httpUrl(raw: string): string | null {
	if (!URL.canParse(raw)) return null;
	const url = new URL(raw);
	return url.protocol === 'http:' || url.protocol === 'https:' ? url.href : null;
}

/**
 * 校验登录页的 `next` 回跳目标：按 WHATWG URL 解析，只允许同源站内路径，
 * 拦截 `/\evil.com`、`/\t/evil.com`、`/..//evil.com` 等开放重定向绕过。
 */
export function safeNext(next: string | null | undefined, origin: string): string {
	if (!next || !next.startsWith('/') || /[\u0000-\u001f\u007f]/.test(next)) return '/';
	if (next.startsWith('//') || next.startsWith('/\\')) return '/';
	try {
		const base = new URL(origin);
		if ((base.protocol !== 'http:' && base.protocol !== 'https:') || base.origin === 'null') return '/';
		const parsed = new URL(next, base);
		if (parsed.origin !== base.origin) return '/';
		const clean = parsed.pathname + parsed.search + parsed.hash;
		if (!clean.startsWith('/') || clean.startsWith('//') || clean.startsWith('/\\')) return '/';
		if (new URL(clean, base).origin !== base.origin) return '/';
		return clean;
	} catch {
		return '/';
	}
}
