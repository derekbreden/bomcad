import { declareArrival } from "../../receive/arrival";
import { customerLists } from "../operations/guest/customerList";

export default declareArrival(customerLists, () => import("./CustomerListReceiver").then(module => module.CustomerListReceiver));
