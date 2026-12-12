<script setup lang="ts">
import { onMounted, onUnmounted } from "vue";
import { useI18n } from "vue-i18n";

/** 羊皮纸风格二次确认框：复用 style.css 的 .modal 系（position: fixed 浮层） */
const props = defineProps<{
  title: string;
  message: string;
  detail?: string | null;
  confirmLabel?: string;
  /** 标题旁的小字；不传则用默认的「此操作会直接改动磁盘文件」 */
  subtitle?: string | null;
  busy?: boolean;
  error?: string | null;
  /** false = 用金色主按钮（“全部启用”这类非破坏性操作）；默认 true = 红色危险按钮 */
  danger?: boolean;
  /** 左按钮文案；不传则用「取消」（订阅提示这类非取消语义的弹窗可传「我知道了」） */
  cancelLabel?: string;
  /** true = 只保留左按钮（「这件事现在做不了，只能关掉」的场景） */
  confirmHidden?: boolean;
}>();

const emit = defineEmits<{ (e: "confirm"): void; (e: "cancel"): void }>();

const { t } = useI18n();

function onKey(event: KeyboardEvent) {
  if (event.key !== "Escape" || props.busy) return;
  emit("cancel");
}

onMounted(() => window.addEventListener("keydown", onKey));
onUnmounted(() => window.removeEventListener("keydown", onKey));
</script>

<template>
  <div class="modal-backdrop" @click.self="busy ? null : emit('cancel')">
    <div class="modal confirm-modal" role="dialog" aria-modal="true">
      <div class="modal-head">
        <h2>{{ title }}</h2>
        <span class="modal-sub">{{ subtitle ?? t("confirm.diskWarning") }}</span>
        <button type="button" class="modal-x" :disabled="busy" @click="emit('cancel')">✕</button>
      </div>
      <div class="modal-body">
        <p class="confirm-text">{{ message }}</p>
        <p v-if="detail" class="confirm-detail mono">{{ detail }}</p>
        <!-- 附加说明区：迁移预检这类需要列清单的弹窗用（可选，不传则完全不渲染） -->
        <div v-if="$slots.extra" class="confirm-extra">
          <slot name="extra" />
        </div>
        <div v-if="error" class="path-error">{{ error }}</div>
        <div class="confirm-actions">
          <button type="button" :disabled="busy" @click="emit('cancel')">
            {{ cancelLabel ?? t("confirm.cancel") }}
          </button>
          <button
            v-if="!confirmHidden"
            type="button"
            :class="danger === false ? 'primary' : 'danger'"
            :disabled="busy"
            @click="emit('confirm')"
          >
            {{ busy ? t("confirm.working") : (confirmLabel ?? t("confirm.defaultConfirm")) }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.modal.confirm-modal {
  width: min(460px, 100%);
}
.confirm-text {
  margin: 0;
  font-size: calc(12.5px * var(--global-scale));
  line-height: 1.9;
  color: var(--parch-dim);
  white-space: pre-line;
}
.confirm-detail {
  margin: 0;
  padding: 7px 9px;
  font-size: calc(11px * var(--global-scale));
  color: var(--muted);
  background: var(--bg-canvas);
  border: 1px solid var(--line-soft);
  border-radius: 3px;
}
.confirm-extra {
  display: grid;
  gap: 6px;
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.7;
  color: var(--parch-dim);
  /* 清单型附加内容（数据目录迁移预检）可能很长：
     限高 + 内部滚动，保证底部确认 / 取消按钮永远不被挤出可视区。
     目前只有 StorageTab 用到 extra 插槽，其他弹窗不传则完全不渲染。 */
  max-height: min(46vh, 360px);
  overflow-y: auto;
  padding-right: 4px;
}
.confirm-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 2px;
}
.confirm-actions button {
  padding: 5px 15px;
  font-size: calc(11.5px * var(--global-scale));
  letter-spacing: calc(1px * var(--ui-tracking));
}
</style>
