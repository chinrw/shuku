/**
 * 带命名空间的标签精确匹配，裸词仍按子串匹配。
 * 引号包住逗号，转义反斜杠、引号和通配符，保留字面含义。
 */
export function tagTerm(namespace: string, value: string): string {
	const tag = namespace ? `${namespace}:${value}` : value;
	// 数值条件即使加引号也生效。补全传入的是完整标签，拼好后再转义命名空间首字母。
	const prefix = /^(?:read|pages):/i.test(tag) ? '\\' : '';
	return `"${prefix}${tag.replace(/[\\"*%?_]/g, '\\$&')}"`;
}

/** 词条末尾的 `ch` 前面有奇数个反斜杠时它是被转义的普通字符，不算语法。 */
function endsUnescaped(term: string, ch: string): boolean {
	if (!term.endsWith(ch)) return false;
	let backslashes = 0;
	for (let i = term.length - 2; i >= 0 && term[i] === '\\'; i--) backslashes++;
	return backslashes % 2 === 0;
}

/**
 * 拆出搜索语句的最后一个词条，供补全使用。`head` 是它前面的部分（含最后一个
 * 不在引号里的逗号），`text` 去掉了开头的 `-` 和引号，并还原了反斜杠转义。
 * 词条已经用未转义的引号或 `$` 收尾时 `done` 为真，不再补全。
 * 逗号和引号的识别与服务端一致：转义的引号不切换引号状态，转义的逗号不分词。
 */
export function lastTerm(input: string): {
	head: string;
	text: string;
	excluded: boolean;
	done: boolean;
} {
	let quoted = false;
	let escaped = false;
	let cut = 0;
	for (let i = 0; i < input.length; i++) {
		if (escaped) escaped = false;
		else if (input[i] === '\\') escaped = true;
		else if (input[i] === '"') quoted = !quoted;
		else if (input[i] === ',' && !quoted) cut = i + 1;
	}
	const rest = input.slice(cut).trim();
	const excluded = rest.startsWith('-');
	const term = (excluded ? rest.slice(1) : rest).trim();
	const done =
		endsUnescaped(term, '$') ||
		(term.length > 1 && term.startsWith('"') && endsUnescaped(term, '"'));
	const text = term.replace(/^"/, '').replace(/\\(.)/g, '$1');
	return { head: input.slice(0, cut), text, excluded, done };
}

/** 文本里有没有未被反斜杠转义的引号（按连续反斜杠奇偶判定）。 */
function hasUnescapedQuote(text: string): boolean {
	let escaped = false;
	for (let i = 0; i < text.length; i++) {
		if (escaped) escaped = false;
		else if (text[i] === '\\') escaped = true;
		else if (text[i] === '"') return true;
	}
	return false;
}

/**
 * 最后一个词条里空格后面的最后一个词，供补全的第二步使用。服务端只按逗号分词，
 * 但 LRR 的补全按最后一个逗号、空格后面的词查，习惯 LRR 的人会用空格隔开标签。
 * 词条里有引号、已经收尾，或者里面没有空格时是 null。
 */
export function lastWord(
	input: string
): { before: string; text: string; excluded: boolean } | null {
	const term = lastTerm(input);
	const rest = input.slice(term.head.length).trim();
	// 词条里有没转义的引号时，空格可能在引号里，不能拆。
	if (term.done || hasUnescapedQuote(rest) || !/\s/.test(rest)) return null;
	const start = input.search(/\S+$/);
	if (start < 0) return null;
	const word = input.slice(start);
	const excluded = word.startsWith('-');
	const text = (excluded ? word.slice(1) : word).replace(/\\(.)/g, '$1');
	if (text === '') return null;
	return { before: input.slice(0, start).trimEnd(), text, excluded };
}

/**
 * 用补全选中的标签替换最后一个词，前面的空格换成逗号，让它成为单独的词条。
 * 只在 `lastWord` 不是 null 时调用。
 */
export function completeWord(input: string, tag: string): string {
	const word = lastWord(input);
	if (!word) return completeTerm(input, tag);
	const before = endsUnescaped(word.before, '\\') ? `${word.before}\\` : word.before;
	return `${before}, ${word.excluded ? '-' : ''}${tagTerm('', tag)}, `;
}

/** 用补全选中的标签替换最后一个词条，保留排除标记，末尾留好逗号方便接着输入。 */
export function completeTerm(input: string, tag: string): string {
	const { head, excluded } = lastTerm(input);
	const before = head ? `${head} ` : '';
	return `${before}${excluded ? '-' : ''}${tagTerm('', tag)}, `;
}

/**
 * 去掉语句末尾的分隔逗号。只有不在引号里、没有被转义的逗号才是分隔符，
 * `\,` 是词条的一部分，不能当成分隔符删掉。
 */
export function stripTrailingSeparator(input: string): string {
	const trimmed = input.trim();
	const { head } = lastTerm(trimmed);
	return head.length === trimmed.length ? head.slice(0, -1).trimEnd() : trimmed;
}

/** 在搜索语句末尾加上一个精确匹配的标签条件。 */
export function addTerm(input: string, tag: string): string {
	const rest = stripTrailingSeparator(input);
	if (!rest) return tagTerm('', tag);
	// 末尾孤立的反斜杠是普通字符，补一个写成 `\\`，免得它把新加的分隔逗号转义掉。
	const literal = endsUnescaped(rest, '\\') ? `${rest}\\` : rest;
	return `${literal}, ${tagTerm('', tag)}`;
}
