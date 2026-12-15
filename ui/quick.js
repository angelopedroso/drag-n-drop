const events = window.__TAURI__?.event;
await events?.listen("shelf-hover", ({ payload }) => {
  document.body.classList.toggle("over", payload === true);
});
