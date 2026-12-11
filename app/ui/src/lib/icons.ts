// Phosphor Icons (MIT). Only the icons used are bundled.
import microphone from "@phosphor-icons/core/assets/regular/microphone.svg?raw";
import microphoneFill from "@phosphor-icons/core/assets/fill/microphone-fill.svg?raw";
import microphoneSlash from "@phosphor-icons/core/assets/regular/microphone-slash.svg?raw";
import stop from "@phosphor-icons/core/assets/regular/stop.svg?raw";
import stopFill from "@phosphor-icons/core/assets/fill/stop-fill.svg?raw";
import lightning from "@phosphor-icons/core/assets/regular/lightning.svg?raw";
import lightningFill from "@phosphor-icons/core/assets/fill/lightning-fill.svg?raw";
import backspace from "@phosphor-icons/core/assets/regular/backspace.svg?raw";
import warning from "@phosphor-icons/core/assets/regular/warning.svg?raw";
import warningFill from "@phosphor-icons/core/assets/fill/warning-fill.svg?raw";
import swap from "@phosphor-icons/core/assets/regular/arrows-left-right.svg?raw";
import house from "@phosphor-icons/core/assets/regular/house.svg?raw";
import pack from "@phosphor-icons/core/assets/regular/package.svg?raw";
import download from "@phosphor-icons/core/assets/regular/download-simple.svg?raw";
import history from "@phosphor-icons/core/assets/regular/clock-counter-clockwise.svg?raw";
import words from "@phosphor-icons/core/assets/regular/text-aa.svg?raw";
import gear from "@phosphor-icons/core/assets/regular/gear.svg?raw";
import check from "@phosphor-icons/core/assets/regular/check.svg?raw";
import checkCircle from "@phosphor-icons/core/assets/regular/check-circle.svg?raw";
import x from "@phosphor-icons/core/assets/regular/x.svg?raw";
import copy from "@phosphor-icons/core/assets/regular/copy.svg?raw";
import trash from "@phosphor-icons/core/assets/regular/trash.svg?raw";
import search from "@phosphor-icons/core/assets/regular/magnifying-glass.svg?raw";
import caretDown from "@phosphor-icons/core/assets/regular/caret-down.svg?raw";
import shield from "@phosphor-icons/core/assets/regular/shield-check.svg?raw";
import pause from "@phosphor-icons/core/assets/regular/pause.svg?raw";
import play from "@phosphor-icons/core/assets/regular/play.svg?raw";
import cpu from "@phosphor-icons/core/assets/regular/cpu.svg?raw";
import spinner from "@phosphor-icons/core/assets/regular/circle-notch.svg?raw";
import drive from "@phosphor-icons/core/assets/regular/hard-drives.svg?raw";
import upload from "@phosphor-icons/core/assets/regular/upload-simple.svg?raw";
import pencil from "@phosphor-icons/core/assets/regular/pencil-simple.svg?raw";
import keyboard from "@phosphor-icons/core/assets/regular/keyboard.svg?raw";
import info from "@phosphor-icons/core/assets/regular/info.svg?raw";
import external from "@phosphor-icons/core/assets/regular/arrow-up-right.svg?raw";
import lock from "@phosphor-icons/core/assets/regular/lock.svg?raw";
import translate from "@phosphor-icons/core/assets/regular/translate.svg?raw";
import plus from "@phosphor-icons/core/assets/regular/plus.svg?raw";
import undo from "@phosphor-icons/core/assets/regular/arrow-counter-clockwise.svg?raw";
import clipboard from "@phosphor-icons/core/assets/regular/clipboard-text.svg?raw";
import arrowRight from "@phosphor-icons/core/assets/regular/arrow-right.svg?raw";
import arrowLeft from "@phosphor-icons/core/assets/regular/arrow-left.svg?raw";

export const icons = {
  microphone, microphoneFill, microphoneSlash, stop, stopFill, lightning, lightningFill, backspace, warning, warningFill,
  swap, house, pack, download, history, words, gear, check, checkCircle, x, copy, trash, search, caretDown, shield, pause,
  play, cpu, spinner, drive, upload, pencil, keyboard, info, external, lock, translate, plus, undo, clipboard, arrowRight, arrowLeft,
} as const;
export type IconName = keyof typeof icons;
