<template><AppCombobox v-bind="$attrs" :model-value="modelValue" :options="options" :small="small" :placeholder="placeholder" :label="label" :disabled="disabled" :empty-label="emptyLabel" :allow-custom="allowCustom" @update:model-value="$emit('update:modelValue', $event)" /></template><script setup lang="ts">
import AppCombobox from './AppCombobox.vue';
withDefaults(defineProps<{
    modelValue: string;
    options: {
        value: string;
        label: string;
    }[];
    small?: boolean;
    placeholder?: string;
    label?: string;
    disabled?: boolean;
    emptyLabel?: string;
    /** Whether text that is not one of the options can be submitted (default true). */
    allowCustom?: boolean;
}>(), { allowCustom: true });
defineEmits<{
    'update:modelValue': [
        value: string
    ];
}>();
</script>
