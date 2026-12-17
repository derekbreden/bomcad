import { declareArrival } from "../../receive/arrival";
import { bankChecks } from "./bankCheckWork";

export default declareArrival(bankChecks, () => import("./BankCheckReceiver").then(module => module.BankCheckReceiver));
