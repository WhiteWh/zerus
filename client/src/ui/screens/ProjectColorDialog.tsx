import { LabelColorDialog } from "../components/LabelColorDialog";
import { paletteHex } from "../components/ColorPicker";
import { ProjectLabel } from "../components/ProjectLabel";
import { settings, setSetting } from "../../store/settings";
import { setProjectColor } from "../../store/organization";
import { projectsPage } from "../../store/projects";
import { toast } from "../../store/notices";
import type { Project } from "../../types";
import { tr } from "../../i18n";

export default function ProjectColorDialog(props: { project: Project; origin?: HTMLElement; close: () => void }) {
  const p = props.project;
  const initial = (p.color ?? paletteHex(p.palette)).toLowerCase();
  const styleKey = `projects/vivid/${p.id}`;
  const save = async (color: string, vivid: boolean) => {
    if (!projectsPage().projects.some(current => current.id === p.id && current.accessible)) {
      toast(tr("Project color"), tr("This project is no longer listed. Open the menu again."), "warn");
      return false;
    }
    if (color !== initial && (await setProjectColor(p.id, color)).outcome === "refused") return false;
    if (await setSetting(styleKey, vivid)) return true;
    toast(tr("Project color"), tr("The project style could not be saved. Try again."), "warn", true);
    return false;
  };
  return <LabelColorDialog id="pc" title={tr("Project color")} hint={tr("Project color is shared. Label style is saved on this device.")}
    initial={initial} vivid={settings[styleKey] === true} origin={props.origin} close={props.close} save={save}
    preview={(color, vivid) => <ProjectLabel project={{ ...p, color: color() === initial ? p.color : color() }} vivid={vivid()} class="pc-preview" />} />;
}
