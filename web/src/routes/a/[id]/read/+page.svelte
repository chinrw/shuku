<script lang="ts">
	import Reader from './Reader.svelte';

	// 换书或同系列切话时通过 key 重建阅读器，既保证所有页面状态彻底重置，又留在 SPA 里做原地 replace 导航。
	let { data } = $props();
</script>

{#key data.archive.id}
	<Reader {data} />
{/key}
