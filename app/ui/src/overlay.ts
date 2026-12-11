import "./fonts/fonts.css";
import "../../../design-tokens/tokens.css";
import "./app.css";
import { mount } from "svelte";
import Overlay from "./Overlay.svelte";

mount(Overlay, { target: document.getElementById("app")! });
