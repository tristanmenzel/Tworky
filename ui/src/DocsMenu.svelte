<script lang="ts">
  import { tick, untrack } from 'svelte'
  import { overlay } from './overlay.svelte'

  export interface DocEntry {
    tab: string
    label: string
    path: string
    hidden: boolean
  }

  let {
    docs,
    current,
    title,
    onSelect,
  }: { docs: DocEntry[]; current: string; title: string; onSelect: (tab: string) => void } = $props()

  const MARGIN = 8

  let open = $state(false)
  let root: HTMLDivElement
  let trigger: HTMLButtonElement
  let popup = $state<HTMLDivElement>()
  let pos = $state({ left: 0, top: 0, maxHeight: 0 })

  const active = $derived(docs.find((d) => d.hidden && d.tab === current))

  $effect(() => {
    if (!open) return
    untrack(() => overlay.open++)
    return () => overlay.open--
  })

  async function toggle() {
    if (open) {
      open = false
      return
    }
    const r = trigger.getBoundingClientRect()
    pos = { left: r.left, top: r.bottom + 4, maxHeight: Math.max(window.innerHeight - r.bottom - 4 - MARGIN, 120) }
    open = true
    await tick()
    if (!popup) return
    const width = popup.offsetWidth
    pos.left = Math.max(MARGIN, Math.min(pos.left, window.innerWidth - width - MARGIN))
  }

  function choose(tab: string) {
    open = false
    onSelect(tab)
  }
</script>

<svelte:window
  onclick={(e) => {
    if (open && !root.contains(e.target as Node)) open = false
  }}
  onkeydown={(e) => {
    if (open && e.key === 'Escape') open = false
  }}
  onresize={() => (open = false)}
/>

<div class="tab" class:active={!!active} bind:this={root}>
  <button bind:this={trigger} {title} aria-haspopup="menu" aria-expanded={open} onclick={toggle}>
    📄 Docs ({docs.length}){#if active}
      · {active.label}{/if}
  </button>
  {#if open}
    <div
      class="popup"
      role="menu"
      bind:this={popup}
      style:left="{pos.left}px"
      style:top="{pos.top}px"
      style:max-height="{pos.maxHeight}px"
    >
      {#each docs as d (d.tab)}
        <button
          role="menuitemradio"
          aria-checked={d.tab === current}
          class:current={d.tab === current}
          title={d.path}
          onclick={() => choose(d.tab)}
        >
          <span class="check">{d.tab === current ? '✓' : ''}</span>
          <span class="name">{d.label}</span>
          {#if d.hidden}<span class="muted hidden">hidden</span>{/if}
        </button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .tab {
    display: flex;
    align-items: center;
    border-radius: 6px 6px 0 0;
    border: 1px solid transparent;
    border-bottom: 0;
  }
  .tab.active {
    background: var(--bg);
    border-color: var(--border);
  }
  .tab > button {
    background: none;
    border: 0;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .popup {
    position: fixed;
    z-index: 20;
    min-width: 200px;
    max-width: 320px;
    overflow-y: auto;
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 4px;
    box-shadow: 0 6px 20px rgb(0 0 0 / 0.18);
    display: flex;
    flex-direction: column;
  }
  .popup button {
    flex: none;
    background: none;
    border: 0;
    text-align: left;
    padding: 6px 8px;
    border-radius: 5px;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .popup button:hover {
    background: var(--panel-2);
  }
  .check {
    width: 12px;
    flex: none;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .hidden {
    font-size: 11px;
  }
</style>
