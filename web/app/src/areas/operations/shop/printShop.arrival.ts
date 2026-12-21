import { declareArrival } from "../../../receive/arrival";
import { printCostShops } from "../printCost/printCostWork";

export default declareArrival(
  printCostShops,
  () => import("./PrintShopReceiver").then(module => module.PrintShopReceiver),
);
