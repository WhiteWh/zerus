import { createRoot } from 'solid-js';
import { describe, expect, it } from 'vitest';
import { createImageHandoff, imageSize } from './attachment-image';

describe('stable sent-image presentation',()=>{
 it('validates optional native image dimensions',()=>{
  expect(imageSize({width:2560,height:720})).toEqual({width:2560,height:720});
  expect(imageSize({width:0,height:10})).toBeUndefined();expect(imageSize({width:1e9,height:1e9})).toBeUndefined();
 });
 it('only exposes decoded sources and keeps a visible local image during a receipt read',()=>{
  createRoot(dispose=>{
   const handoff=createImageHandoff();
   try {
    handoff.local('local');
    expect(handoff.visible()).toBeUndefined();
    handoff.loaded('local',()=>true);
    handoff.remote('recorded');
    expect(handoff.visible()).toBe('local');
    handoff.loaded('recorded',()=>true);
    expect(handoff.visible()).toBe('local');
    handoff.broken('local',()=>true);
    expect(handoff.visible()).toBe('recorded');
    handoff.reset();
    expect(handoff.visible()).toBeUndefined();
    expect(handoff.loaded('recorded',()=>false)).toBe(false);
    expect(handoff.visible()).toBeUndefined();
   } finally { dispose(); }
  });
 });
 it('uses a loaded recorded copy only after the local copy fails',()=>{
  createRoot(dispose=>{
   const handoff=createImageHandoff();
   try {
    handoff.remote('recorded');handoff.local('local');
    expect(handoff.loaded('recorded',()=>true)).toBe(true);expect(handoff.url()).toBe('local');
    expect(handoff.broken('local',()=>true)).toBe(true);expect(handoff.url()).toBe('recorded');
    expect(handoff.broken('recorded',()=>true)).toBe(true);expect(handoff.url()).toBeUndefined();
   } finally { dispose(); }
  });
 });
 it('clears a missing local copy and admits the same URL after the guarded read restores it',()=>{
  createRoot(dispose=>{
   const handoff=createImageHandoff();
   try {
    handoff.local('zerus-file://localhost/cache/image');
    expect(handoff.broken('zerus-file://localhost/cache/image',()=>true)).toBe(true);
    expect(handoff.url()).toBeUndefined();
    handoff.remote('zerus-file://localhost/cache/image');
    handoff.loaded('zerus-file://localhost/cache/image',()=>true);
    expect(handoff.url()).toBe('zerus-file://localhost/cache/image');
   } finally { dispose(); }
  });
 });
 it('ignores an earlier image mount error after a successful same-URL retry',()=>{
  createRoot(dispose=>{
   const handoff=createImageHandoff();
   try {
    handoff.remote('zerus-file://localhost/cache/image');
    handoff.loaded('zerus-file://localhost/cache/image',()=>true);
    let earlierMountConnected=true;
    expect(handoff.broken('zerus-file://localhost/cache/image',()=>earlierMountConnected)).toBe(true);
    earlierMountConnected=false;
    handoff.remote('zerus-file://localhost/cache/image');
    handoff.loaded('zerus-file://localhost/cache/image',()=>true);
    expect(handoff.broken('zerus-file://localhost/cache/image',()=>earlierMountConnected)).toBe(false);
    expect(handoff.url()).toBe('zerus-file://localhost/cache/image');
   } finally { dispose(); }
  });
 });
 it('keeps a working local source when the recorded copy arrives',()=>{
  createRoot(dispose=>{
   const handoff=createImageHandoff();
   try {
    handoff.local('local');handoff.remote('recorded');
    expect(handoff.url()).toBe('local');
    expect(handoff.broken('recorded',()=>true)).toBe(true);
   } finally { dispose(); }
  });
 });
 it('resets every source and stale error when a reused card changes attachments',()=>{
  createRoot(dispose=>{
   const handoff=createImageHandoff();
   try {
    handoff.local('a');handoff.remote('recorded-a');
    handoff.reset();
    handoff.remote('b');
    handoff.loaded('b',()=>true);
    expect(handoff.url()).toBe('b');
    expect(handoff.broken('a',()=>true)).toBe(false);
    expect(handoff.url()).toBe('b');
   } finally { dispose(); }
  });
 });
 it('does not let a failed local copy replace a working recorded source',()=>{
  createRoot(dispose=>{
   const handoff=createImageHandoff();
   try {
    handoff.remote('recorded');handoff.loaded('recorded',()=>true);handoff.local('local');
    expect(handoff.broken('local',()=>true)).toBe(true);
    expect(handoff.url()).toBe('recorded');
   } finally { dispose(); }
  });
 });
});
