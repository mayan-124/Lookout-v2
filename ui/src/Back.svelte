<script lang="ts">
  // The one Back control: an arrow in the search row's left slot, where the orb
  // sits on Home. Every screen below Home uses it.
  let { onback, title = "Back (Esc)" }: { onback: () => void; title?: string } = $props();
</script>

<button type="button" class="back" {title} aria-label={title} onmousedown={(e) => e.preventDefault()} onclick={onback}>
  <svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round" stroke-linecap="round" aria-hidden="true">
    <path d="M13 8H3.5M7.5 4l-4 4 4 4" />
  </svg>
</button>

<style>
  /* The orb's size, so nothing beside it moves. */
  .back {
    all: unset;
    box-sizing: border-box;
    flex: none;
    width: 28px;
    height: 28px;
    display: grid;
    place-items: center;
    border-radius: 50%;
    cursor: pointer;
    color: var(--text);
    background: var(--field-bg);
    border: 1px solid var(--glass-border);
  }
  .back:hover {
    color: var(--accent-text);
    border-color: var(--hover-border);
  }
  .back:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
</style>
