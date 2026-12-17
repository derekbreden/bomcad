import { declareArrival } from "../../receive/arrival";
import { fitChecks } from "./fitCheckWork";

export default declareArrival(fitChecks, () => import("./FitCheckReceiver").then(module => module.FitCheckReceiver));
