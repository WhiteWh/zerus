import {describe,it,expect} from "vitest";
import {accountModelChoices,accountModelView,computerList,permissionExplanation,savesOn} from "./account-defaults";
import type {AccountModelCatalog,AccountEditView} from "../../bridge";
const catalog:AccountModelCatalog={models:[{id:"example",label:"Example model",effort_options:["low","high"],effort_labels:["Low","High"],default_effort:"high"}],defaults:{model:"example",effort:"high"},provider_defaults:{model:"native",effort:"low"},effort_supported:true};
describe("account-specific defaults",()=>{
  it("names every computer an account edit saves on (zerus-f0uz8)",()=>{
    expect(computerList(["arch","mac","va-kids"],"en")).toBe("arch, mac, and va-kids");
    expect(computerList(["arch","mac"],"ru")).toBe("arch и mac");
    expect(savesOn({label:"Work",machine:"arch",machines:["arch"]})).toBe("Work on arch");
    expect(savesOn({label:"Work",machine:"arch"})).toBe("Work on arch");
    expect(savesOn({label:"Work",machine:"arch",machines:["arch","mac"]})).toBe("Work on arch and mac");
  });
  it("uses the captured account's choices and preserves a missing saved model",()=>{
    expect(accountModelChoices(catalog).map(m=>m.label)).toEqual(["Example model"]);
    const missing={...catalog,defaults:{model:"old",effort:"high"}};
    expect(accountModelChoices(missing).at(-1)?.label).toBe("old (currently unavailable)");
    expect(accountModelView(missing,"old").canSave).toBe(false);expect(accountModelView(missing,"").canSave).toBe(true);
  });
  it("uses labeled model efforts and disables inherited and Kimi effort with Qt's hints",()=>{
    expect(accountModelView(catalog,"example")).toMatchObject({efforts:[{id:"",label:"Provider default"},{id:"low",label:"Low"},{id:"high",label:"High"}],effortEnabled:true,canSave:true});
    expect(accountModelView(catalog,"").effortEnabled).toBe(false);
    expect(accountModelView({...catalog,effort_supported:false},"example")).toMatchObject({efforts:[],effortEnabled:false,hint:"Kimi manages effort in its native settings. This choice sets the model for new conversations."});
    expect(accountModelView({...catalog,models:[]},"").hint).toBe("Open this account's agent once, then refresh to load its models.");
    expect(accountModelView({...catalog,models:[]},"","dsh").hint).toBe("Start or resume a DeepSeek session, then refresh to load its models.");
  });
  it("offers Claude Terminal recovery only for an unavailable catalog",()=>{
    for (const unavailable of [{...catalog,catalog_unavailable:true},{...catalog,models:[],catalog_unavailable:true}]) {
      expect(accountModelView(unavailable,"other","claude").hint).toBe("Claude's model list is unavailable. Open Terminal, run /model in Claude, then refresh.");
      expect(unavailable.defaults).toEqual(catalog.defaults);
    }
    expect(accountModelView(catalog,"other","claude").hint).toBe("This model is absent from the current account catalog. Choose another model or Provider settings.");
  });
  it("offers DeepSeek routes with their native efforts (zerus-v7tqa)",()=>{
    const deepseek:AccountModelCatalog={models:[{id:"deepseek-official/deepseek-flash",label:"DeepSeek-V4.1-Flash (DeepSeek)",effort_options:["off","low","high","max"]}],
      defaults:{model:"deepseek-official/deepseek-flash",effort:"max"},provider_defaults:{model:"deepseek-official/deepseek-flash",effort:""},effort_supported:true};
    expect(accountModelChoices(deepseek).map(m=>m.label)).toEqual(["DeepSeek-V4.1-Flash (DeepSeek)"]);
    expect(accountModelView(deepseek,"deepseek-official/deepseek-flash","dsh")).toMatchObject({efforts:[{id:"",label:"Provider default"},{id:"off",label:"off"},{id:"low",label:"low"},{id:"high",label:"high"},{id:"max",label:"max"}],effortEnabled:true,canSave:true,
      hint:"Choose the reasoning effort for the selected model, or keep its provider default."});
  });
  it("explains the captured provider permission scope",()=>{
    const view={provider:"codex",machine:"studio",permission_mode:"provider",permission_detail:"Configured by the provider."} as AccountEditView;
    expect(permissionExplanation(view,"provider")).toBe("Inherit Codex settings on studio. Configured by the provider.");
    expect(permissionExplanation(view,"bypass")).toBe("Full access without approval prompts or a sandbox.");
    expect(permissionExplanation({...view,provider:"kimi"},"bypass")).toBe("Run tools and answer questions automatically (Never Ask).");
    expect(permissionExplanation({...view,permission_mode:"bypass"},"provider")).not.toContain("Configured by the provider.");
  });
});
