import { declareArrival } from "../../../receive/arrival";
import { plates } from "./plateWork";

export default declareArrival(plates, () => import("./PlateReceiver").then(module => module.PlateReceiver));
