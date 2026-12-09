<script lang="ts">
  import { onMount, tick, untrack } from 'svelte'
  import { api } from './api'
  import Markdown from './Markdown.svelte'

  interface Props {
    workerId: string
    path: string
    onError: (message: string) => void
  }

  let { workerId, path, onError }: Props = $props()

  const POLL_MS = 2000

  let scroller = $state<HTMLDivElement>()
  let text = $state<string | null>(null)
  let notice = $state<string | null>(null)

  async function reveal() {
    try {
      await api.revealDoc(workerId, path)
    } catch (e) {
      onError(String(e))
    }
  }

  onMount(() => {
    const [id, file] = untrack(() => [workerId, path])
    let hash: string | null = null
    let timer: ReturnType<typeof setTimeout> | undefined
    let closed = false
    async function poll() {
      if (!document.hidden) {
        try {
          const read = await api.readDoc(id, file, hash)
          if (closed) return
          notice = read.state === 'missing' ? 'This file no longer exists.' : null
          if (read.state === 'text') {
            const top = scroller?.scrollTop ?? 0
            hash = read.hash
            text = read.text
            await tick()
            if (closed) return
            if (scroller) scroller.scrollTop = top
          }
        } catch (e) {
          if (closed) return
          notice = `Can't show this file: ${e}`
        }
      }
      timer = setTimeout(poll, POLL_MS)
    }
    poll()
    return () => {
      closed = true
      clearTimeout(timer)
    }
  })
</script>

<div class="doc">
  <div class="toolbar">
    <code class="path" title={path}>{path}</code>
    <button onclick={reveal}>Open folder</button>
  </div>
  <div class="body" bind:this={scroller}>
    {#if notice}
      <p class="muted">{notice}</p>
    {/if}
    {#if text !== null}
      <Markdown source={text} empty="_This file is empty._" />
    {:else if !notice}
      <p class="muted">Loading…</p>
    {/if}
  </div>
</div>

<style>
  .doc {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
    background: var(--panel);
    min-width: 0;
  }
  .path {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .toolbar button {
    flex: none;
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 16px 24px 32px;
  }
  .body > :global(*) {
    max-width: 980px;
  }
</style>
