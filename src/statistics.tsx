import { createRoot } from "react-dom/client";
import "./statistics/statistics.css";
import { StatisticsApp } from "./statistics/StatisticsApp";

const root = createRoot(document.getElementById("root")!);
root.render(<StatisticsApp />);
window.addEventListener("pagehide", () => root.unmount(), { once: true });
