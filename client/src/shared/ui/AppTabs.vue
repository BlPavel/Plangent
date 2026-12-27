<template>
  <div :role="segmented ? 'group' : 'tablist'" :aria-label="label" :aria-orientation="variant === 'side' ? 'vertical' : 'horizontal'" class="tabs" :class="[variant, { segmented, rich, bare, compact, large, shrink, wrap }]">
    <template v-for="item in items" :key="item.value">
      <div v-if="rich" :draggable="draggable && !item.disabled" @dragstart="emit('tab-dragstart', item.value, $event)" role="tab" :data-id="item.value" :aria-selected="modelValue === item.value" :aria-disabled="item.disabled || undefined" :title="item.title" :tabindex="modelValue === item.value || (!items.some(i => i.value === modelValue && !i.disabled) && items.find(i => !i.disabled) === item) ? 0 : -1" :class="{ active: modelValue === item.value, disabled: item.disabled }" @click="!item.disabled && clickTab(item.value, $event)" @dblclick="emit('tab-dblclick', item.value)" @contextmenu.prevent="emit('tab-contextmenu', item.value, $event)" @mousedown.middle.prevent="emit('tab-middle', item.value)" @keydown="key($event, item.value)"><slot name="item" :item="item">{{ item.label }}</slot></div>
      <button v-else type="button" :role="segmented ? undefined : 'tab'" :aria-selected="segmented ? undefined : modelValue === item.value" :aria-pressed="segmented ? modelValue === item.value : undefined" :disabled="item.disabled" :title="item.title ?? (shrink ? item.label : undefined)" :tabindex="modelValue === item.value || (!items.some(i => i.value === modelValue && !i.disabled) && items.find(i => !i.disabled) === item) ? 0 : -1" :class="{ active: modelValue === item.value }" @click="emit('update:modelValue', item.value)" @keydown="key($event, item.value)"><span class="tab-label">{{ item.label }}</span><AppCount class="tab-count" v-if="item.count !== undefined" :value="item.count" :tone="item.tone" /></button>
    </template>
  </div>
</template><script setup lang="ts">
import AppCount from './AppCount.vue';
const props = withDefaults(defineProps<{
    modelValue: string;
    items: {
        value: string;
        label: string;
        disabled?: boolean;
        count?: number;
        tone?: string;
        title?: string;
    }[];
    variant?: 'line' | 'side';
    label?: string;
    segmented?: boolean;
    rich?: boolean;
    draggable?: boolean;
    /** No bottom line, for tabs that sit inside a bar which draws its own. */
    bare?: boolean;
    /** Smaller tabs for sub-filters inside a panel. */
    compact?: boolean;
    /** Keep panel tabs on one row and truncate labels when space is limited. */
    shrink?: boolean;
    /** Bigger tabs for a page's main navigation (the stages of a work). */
    large?: boolean;
    /** Let tabs wrap onto another line when the row is narrow. */
    wrap?: boolean;
}>(), { variant: 'line' });
const emit = defineEmits<{
    'tab-click': [value: string, event: MouseEvent];
    'tab-dblclick': [value: string];
    'tab-contextmenu': [value: string, event: MouseEvent];
    'tab-middle': [value: string];
    'tab-dragstart': [value: string, event: DragEvent];
    'update:modelValue': [
        value: string
    ];
}>();
function clickTab(value: string, event: MouseEvent) {
    emit('tab-click', value, event);
    emit('update:modelValue', value);
}
function key(event: KeyboardEvent, value: string) { if (props.rich && event.target !== event.currentTarget) return; if (['INPUT', 'TEXTAREA'].includes((event.target as HTMLElement)?.tagName)) return; if (props.rich && ['Enter', ' '].includes(event.key)) { event.preventDefault(); if (!props.items.find(i => i.value === value)?.disabled) emit('update:modelValue', value); return; } if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key))
    return; event.preventDefault(); const items = props.items.filter(i => !i.disabled); const at = items.findIndex(i => i.value === value); const next = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1 : (at + (['ArrowLeft', 'ArrowUp'].includes(event.key) ? -1 : 1) + items.length) % items.length; const item = items[next]; if (!item)
    return; emit('update:modelValue', item.value); const buttons = (event.currentTarget as HTMLElement).parentElement?.querySelectorAll<HTMLElement>(props.rich ? '[role=tab]:not([aria-disabled=true])' : 'button:not(:disabled)'); buttons?.[next]?.focus(); }
</script><style scoped>.tabs{display:flex;gap:var(--sp-1);border-bottom:1px solid var(--border)}.tabs.shrink{min-width:0}.tabs.wrap{flex-wrap:wrap}.tabs.shrink > button{flex:1 1 auto;min-width:0;padding-inline:var(--sp-2)}.tabs.shrink .tab-label{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.tabs.shrink .tab-count{flex-shrink:0}.tabs.side{flex-direction:column;border-bottom:0}.tabs.bare{border-bottom:0}.tabs.compact button{padding:var(--sp-1) var(--sp-2);font-size:var(--fs-xs)}.tabs button{display:flex;align-items:center;white-space:nowrap;gap:var(--sp-1);border:0;border-bottom:2px solid transparent;padding:var(--sp-2) var(--sp-3);color:var(--text-muted);background:transparent;font:var(--fw-medium) var(--fs-sm)/var(--lh-normal) var(--font-sans);cursor:pointer}.tabs button.active{color:var(--text);border-color:var(--blue)}.tabs button:hover:not(:disabled){background:var(--bg-hover)}.tabs button:disabled{opacity:.45;cursor:not-allowed}.tabs button:focus-visible{outline:var(--focus-outline);outline-offset:-2px}.tabs.side button.active{background:var(--blue-soft);border-color:transparent}.segmented{box-sizing:border-box;height:var(--size-sm);border:1px solid var(--border-strong);border-radius:var(--radius-sm);padding:2px;gap:2px}.segmented button{border:0;border-radius:var(--radius-xs);padding:0 var(--sp-2)}.segmented button.active{background:var(--blue-soft);color:var(--blue-hover)}.rich > [role=tab]{flex-shrink:0;display:flex;align-items:center;gap:var(--sp-2);padding:var(--sp-1) var(--sp-2);color:var(--text-muted);cursor:pointer;border-bottom:2px solid transparent}.rich > [role=tab].active{color:var(--text);border-color:var(--blue)}.rich > [role=tab]:focus-visible{outline:var(--focus-outline)}.rich > [role=tab].disabled{opacity:.45;cursor:not-allowed}.large.rich > [role=tab]{padding:var(--sp-2) var(--sp-1);margin-right:var(--sp-4);font-size:var(--fs-base);font-weight:var(--fw-medium)}.large.rich > [role=tab].active{font-weight:var(--fw-semibold)}</style>
