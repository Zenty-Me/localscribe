<script setup lang="ts">
import { computed } from "vue";
import type { AudioLevel } from "@/types/protocol";

const props = defineProps<{
  level: AudioLevel | null;
}>();

function visualPercent(value: number): string {
  const clamped = Math.min(1, Math.max(0, value));
  return `${Math.round(Math.sqrt(clamped) * 100)}%`;
}

const rmsWidth = computed(() => (props.level ? visualPercent(props.level.rms) : "0%"));
const peakWidth = computed(() => (props.level ? visualPercent(props.level.peak) : "0%"));
const rmsText = computed(() => (props.level ? props.level.rms.toFixed(3) : "—"));
const peakText = computed(() => (props.level ? props.level.peak.toFixed(3) : "—"));
const vadLabel = computed(() => {
  if (!props.level) return "无数据";
  if (props.level.speech_active) return `检测到语音 · ${props.level.speech_prob.toFixed(2)}`;
  return "等待语音";
});
</script>

<template>
  <div class="level-meter">
    <div class="meter-row">
      <span class="meter-label">RMS</span>
      <div class="meter-track" aria-hidden="true">
        <div class="meter-fill" :style="{ width: rmsWidth }"></div>
      </div>
      <span class="meter-value num">{{ rmsText }}</span>
    </div>
    <div class="meter-row">
      <span class="meter-label">Peak</span>
      <div class="meter-track" aria-hidden="true">
        <div class="meter-fill meter-fill-peak" :style="{ width: peakWidth }"></div>
      </div>
      <span class="meter-value num">{{ peakText }}</span>
    </div>
    <div class="vad-indicator" :class="{ active: props.level?.speech_active }">
      <span class="vad-lamp" aria-hidden="true"></span>
      <span>VAD 语音检测：{{ vadLabel }}</span>
    </div>
  </div>
</template>
