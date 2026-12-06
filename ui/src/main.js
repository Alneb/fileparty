import { mount } from "svelte";
import "./app.css";
import App from "./App.svelte";
import { applyTheme } from "./lib/settings.svelte.js";

applyTheme(); // before the first paint: no flash of the wrong palette

const app = mount(App, { target: document.getElementById("app") });

export default app;
