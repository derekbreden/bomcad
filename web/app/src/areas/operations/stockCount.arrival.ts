import { declareArrival } from "../../receive/arrival";
import { stockCounts } from "./stockCounts";

export default declareArrival(stockCounts, () => import("./StockCountReceiver").then(module => module.StockCountReceiver));
