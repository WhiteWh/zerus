import { flag, setSetting } from "../../store/settings";

/** Activity's Detailed output: tools, thinking and every step of a turn (on by default in the fork). */
const activityDetailsKey = "workspace/activityDetailedOutput";
export const activityDetails = () => flag(activityDetailsKey);
export const setActivityDetails = (enabled: boolean) => { void setSetting(activityDetailsKey, enabled); };
