import { declareArrival } from "../../receive/arrival";
import { purchaseDecisions } from "./purchaseWork";

export default declareArrival(purchaseDecisions, () => import("./PurchaseReceiver").then(module => module.PurchaseReceiver));
