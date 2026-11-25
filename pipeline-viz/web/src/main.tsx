import { createRoot } from "react-dom/client";
import "./styles/tokens.css";
import "./styles/app.css";
import App from "./components/App";

const container = document.getElementById("root");
if (container) {
  createRoot(container).render(<App />);
}
