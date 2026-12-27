import { MathUtils, Vector3 } from "three";
import type { View } from "./world";

/* A flight never stores a path. It stores how far the camera is from where it should be, and lets that distance die
 * out. The destination may move meanwhile, and a new click just measures the distance again, with the speed that the
 * camera already has: that is why it can change its mind in the middle without a jump. */

const TAU = Math.PI * 2;
const shortest = (a: number) => MathUtils.euclideanModulo(a + Math.PI, TAU) - Math.PI;
/** Quintic curves from 1 (or from a speed of 1) to 0, and they get there with no speed left. */
const settle = (s: number) => 1 - s * s * s * (10 - 15 * s + 6 * s * s);
const coast = (s: number) => s - s * s * s * (6 - 8 * s + 3 * s * s);

const UP = new Vector3(0, 1, 0);
const tmp = new Vector3(), aimAt = new Vector3();

export class Flight {
  /** Position before going around bodies, and its speed. */
  private raw = new Vector3();
  private speed = new Vector3();
  private gap = new Vector3();
  private push = new Vector3();
  private lift = 0;
  private yaw = 0;
  private pitch = 0;
  private turn = { yaw: 0, pitch: 0 };
  private off = { yaw: 0, pitch: 0, dyaw: 0, dpitch: 0 };
  private t = 1;
  private T = 1;
  private fresh = false;
  readonly pos = new Vector3();
  readonly dir = new Vector3(0, 0, -1);

  get progress() { return Math.min(1, this.t / this.T); }
  /** 0 when resting, 1 in the middle of a long trip. */
  get rush() { const s = this.progress; return 16 * s * s * (1 - s) * (1 - s) * Math.min(1, this.gap.length() / 70); }

  /** Starts (or changes) a trip on the next step. */
  leave() { this.fresh = true; }

  snap(view: View) {
    this.t = this.T = 1;
    this.fresh = false;
    this.raw.copy(view.pos);
    this.speed.set(0, 0, 0);
    this.gap.set(0, 0, 0);
    this.turn.yaw = this.turn.pitch = 0;
    this.off = { yaw: 0, pitch: 0, dyaw: 0, dpitch: 0 };
  }

  /** `around` bends a position so that it never goes through a body. */
  step(dt: number, view: View, around: (p: Vector3) => void) {
    if (this.fresh) {
      this.gap.copy(this.raw).sub(view.pos);
      this.push.copy(this.speed);
      const far = this.gap.length();
      this.T = MathUtils.clamp(0.75 + far * 0.01, 0.75, 1.65);
      this.lift = Math.min(16, far * 0.17);
      this.t = 0;
    }
    this.t += dt;
    const s = this.progress, before = tmp.copy(this.raw).clone();
    this.raw.copy(view.pos)
      .addScaledVector(this.gap, settle(s))
      .addScaledVector(this.push, coast(s) * this.T)
      .addScaledVector(UP, this.lift * 16 * s * s * (1 - s) * (1 - s));
    if (dt > 0) this.speed.copy(this.raw).sub(before).divideScalar(dt);

    const was = this.aim(this.pos, view.focus);
    this.pos.copy(this.raw);
    around(this.pos);
    const now = this.aim(this.pos, view.focus);
    if (this.fresh) {
      this.fresh = false;
      this.off = {
        yaw: shortest(this.yaw - was.yaw), pitch: this.pitch - was.pitch,
        dyaw: dt > 0 ? this.turn.yaw - shortest(now.yaw - was.yaw) / dt : 0,
        dpitch: dt > 0 ? this.turn.pitch - (now.pitch - was.pitch) / dt : 0,
      };
    }
    // The head turns to the destination before the body gets there.
    const TT = this.T * 0.82, q = Math.min(1, this.t / TT);
    const yaw = now.yaw + this.off.yaw * settle(q) + this.off.dyaw * coast(q) * TT;
    const pitch = MathUtils.clamp(now.pitch + this.off.pitch * settle(q) + this.off.dpitch * coast(q) * TT, -1.45, 1.45);
    if (dt > 0) { this.turn.yaw = shortest(yaw - this.yaw) / dt; this.turn.pitch = (pitch - this.pitch) / dt; }
    this.yaw = yaw;
    this.pitch = pitch;
    this.dir.set(Math.cos(yaw) * Math.cos(pitch), Math.sin(pitch), Math.sin(yaw) * Math.cos(pitch));
  }

  private aim(from: Vector3, to: Vector3) {
    aimAt.copy(to).sub(from);
    return { yaw: Math.atan2(aimAt.z, aimAt.x), pitch: Math.atan2(aimAt.y, Math.hypot(aimAt.x, aimAt.z)) };
  }
}

/** Pushes a point out of a ball, smoothly: far from it nothing changes. */
export const avoid = (p: Vector3, center: Vector3, radius: number) => {
  tmp.copy(p).sub(center);
  const d = tmp.length();
  if (d >= 2 * radius || d < 1e-4) return;
  p.copy(center).addScaledVector(tmp, (radius + (d * d) / (4 * radius)) / d);
};
