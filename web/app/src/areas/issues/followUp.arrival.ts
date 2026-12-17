import { declareArrival } from "../../receive/arrival";
import { followUps } from "./followUpWork";

export default declareArrival(followUps, () => import("./FollowUpReceiver").then(module => module.FollowUpReceiver));
