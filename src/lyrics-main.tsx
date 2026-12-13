import React from "react";
import ReactDOM from "react-dom/client";
import { LyricsWindow } from "./LyricsWindow";
import "./styles/index.css";

ReactDOM.createRoot(document.getElementById("lyrics-root") as HTMLElement).render(
  <React.StrictMode>
    <LyricsWindow />
  </React.StrictMode>
);
