import { tick } from 'svelte';

/**
 * Toggles `.more-right` while a horizontal strip has hidden overflow to the right,
 * and scrolls the active item (`[aria-current="page"]` or `[aria-selected="true"]`)
 * into view on mount and whenever `key` changes.
 */
export function scrollCue(node: HTMLElement, key?: string) {
	let raf = 0;
	let destroyed = false;

	function measure() {
		if (destroyed) return;
		const hasMore = node.scrollWidth - node.clientWidth - node.scrollLeft > 2;
		node.classList.toggle('more-right', hasMore);
	}

	function centerActive() {
		if (destroyed) return;
		if (node.scrollWidth > node.clientWidth + 1) {
			const active = node.querySelector<HTMLElement>(
				'[aria-current="page"], [aria-selected="true"]'
			);
			active?.scrollIntoView({ inline: 'center', block: 'nearest' });
		}
		measure();
	}

	function scheduleCenter() {
		cancelAnimationFrame(raf);
		void tick().then(() => {
			if (destroyed) return;
			raf = requestAnimationFrame(centerActive);
		});
	}

	const resizeObserver = new ResizeObserver(measure);
	resizeObserver.observe(node);
	const mutationObserver = new MutationObserver(measure);
	mutationObserver.observe(node, { childList: true, subtree: true, characterData: true });
	node.addEventListener('scroll', measure, { passive: true });
	scheduleCenter();

	return {
		update(nextKey?: string) {
			if (nextKey !== key) {
				key = nextKey;
				scheduleCenter();
			} else {
				measure();
			}
		},
		destroy() {
			destroyed = true;
			cancelAnimationFrame(raf);
			resizeObserver.disconnect();
			mutationObserver.disconnect();
			node.removeEventListener('scroll', measure);
		}
	};
}
