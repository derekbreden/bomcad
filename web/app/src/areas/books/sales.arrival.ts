import { declareArrival } from "../../receive/arrival";
import { estimates, invoices } from "../operations/guest/guestSalesRecord";

const receiver = () => import("./SalesReceiver").then(module => module.SalesReceiver);

export default [declareArrival(estimates, receiver), declareArrival(invoices, receiver)];
