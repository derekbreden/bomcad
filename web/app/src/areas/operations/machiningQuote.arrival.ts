import { declareArrival } from "../../receive/arrival";
import { machiningQuotes } from "./machiningQuotes";

export default declareArrival(machiningQuotes, () => import("./MachiningQuoteReceiver").then(module => module.MachiningQuoteReceiver));
