import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles.css";

/** 顶层错误边界：渲染异常时显示可读信息与重载按钮，避免整页空白。 */
class ErrorBoundary extends React.Component<
  { children: React.ReactNode },
  { error: Error | null }
> {
  state: { error: Error | null } = { error: null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  componentDidCatch(error: Error, info: React.ErrorInfo) {
    console.error("界面渲染异常", error, info);
    try {
      void (window as unknown as { __TAURI_INTERNALS__?: { invoke: (c: string, a: unknown) => Promise<unknown> } })
        .__TAURI_INTERNALS__?.invoke("log_line", { level: "ERROR", message: `界面渲染异常: ${String(error)}` });
    } catch {
      /* ignore */
    }
  }

  render() {
    if (this.state.error) {
      return (
        <div className="fatal-screen">
          <div className="fatal-card">
            <h2>界面遇到错误</h2>
            <p className="mono">{String(this.state.error?.message || this.state.error)}</p>
            <p className="muted small">
              这通常由某封邮件的异常内容触发，可点击「重新加载界面」恢复；若持续出现，请把上方信息连同
              app.log 发给开发者。
            </p>
            <button className="btn btn-primary" onClick={() => window.location.reload()}>
              重新加载界面
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>
);
