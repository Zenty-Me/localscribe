<script setup lang="ts">
import { computed } from "vue";
import type { AudioLevel } from "@/types/protocol";

const props = defineProps<{
  level: AudioLevel | null;
}>();

function visualScale(value: number): string {
  const clamped = Math.min(1, Math.max(0, value));
  return `scaleX(${Math.sqrt(clamped).toFixed(4)})`;
}

const rmsScale = computed(() => (props.level ? visualScale(props.level.rms) : "scaleX(0)"));
const peakScale = computed(() => (props.level ? visualScale(props.level.peak) : "scaleX(0)"));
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
        <div class="meter-fill" :style="{ transform: rmsScale }"></div>
      </div>
      <span class="meter-value num">{{ rmsText }}</span>
    </div>
    <div class="meter-row">
      <span class="meter-label">Peak</span>
      <div class="meter-track" aria-hidden="true">
        <div class="meter-fill meter-fill-peak" :style="{ transform: peakScale }"></div>
      </div>
      <span class="meter-value num">{{ peakText }}</span>
    </div>
    <div class="vad-indicator" :class="{ active: props.level?.speech_active }">
      <span class="vad-lamp" aria-hidden="true"></span>
      <span>VAD 语音检测：{{ vadLabel }}</span>
    </div>
  </div>
</template>
