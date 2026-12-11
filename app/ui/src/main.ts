import "./fonts/fonts.css";
import "../../../design-tokens/tokens.css";
import "./app.css";
import { mount } from "svelte";
import App from "./App.svelte";
import { init } from "./lib/app.svelte";

init().then(() => mount(App, { target: document.getElementById("app")! }));
