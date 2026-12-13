import { LabelColorDialog } from "../components/LabelColorDialog";
import { paletteHex } from "../components/ColorPicker";
import { machineAppearance } from "../../store/machineAppearance";
import { setSetting, settings } from "../../store/settings";
import { toast } from "../../store/notices";
import { paletteIndex } from "../sessions/SessionCard";
import { tr } from "../../i18n";

const sixDigit = (color: string) => /^#[\da-f]{3}$/iu.test(color)
  ? `#${[...color.slice(1)].map((digit) => digit + digit).join("")}`
  : color;

export default function MachineColorDialog(props: { alias: string; origin?: HTMLElement; close: () => void }) {
  const slot = paletteIndex(props.alias);
  const initial = machineAppearance(settings, props.alias, "");
  const save = async (color: string, vivid: boolean) => {
    const saved = await Promise.all([
      setSetting(`machines/colors/${props.alias}`, color || null),
      setSetting(`machines/vivid/${props.alias}`, vivid),
    ]);
    if (saved.every(Boolean)) return true;
    toast(tr("Label color"), tr("The machine appearance could not be saved. Try again."), "warn", true);
    return false;
  };
  return <LabelColorDialog id="cd" title={tr("Label color for %1", props.alias)} hint={tr("Saved on this device")}
    initial={sixDigit(initial.color)} vivid={initial.vivid} automatic={paletteHex(slot)}
    origin={props.origin} close={props.close} save={save}
    preview={(color, vivid) => <span class="entity mach-label" classList={{ vivid: vivid() }}
      style={{ "--entity": color() || `var(--z-entity-palette-${slot})` }}>{props.alias}</span>} />;
}
