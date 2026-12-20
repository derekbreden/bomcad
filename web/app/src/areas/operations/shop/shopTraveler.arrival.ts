import { declareArrival } from "../../../receive/arrival";
import { batchTravelers } from "../guest/batchTravelerWork";

export default declareArrival(
  batchTravelers,
  () => import("./ShopTravelerReceiver").then(module => module.ShopTravelerReceiver),
);
