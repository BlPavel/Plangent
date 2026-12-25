import type { MaterialType } from './index';
import type { LibraryItemType } from '../../../models';
import { builtinProtocol, defaultInstructionText } from '../../settings';

/** Texts and library types of a preparation section; content comes from plangent-builtins. */
export interface MaterialKind {
  templateType: LibraryItemType; reviewInstructionType: LibraryItemType; reviewSkillType: LibraryItemType;
  idPrefix: 'D' | 'Q'; title: string; defaultTemplate: string; protocol: string;
  defaultReviewInstruction: string; reviewSkillAuthoring: string;
}

export const MATERIAL_KINDS: Record<MaterialType, MaterialKind> = {
  architecture: {
    templateType: 'architecture-template', reviewInstructionType: 'architecture-review-instruction',
    reviewSkillType: 'architecture-review-skill', idPrefix: 'D', title: 'Архитектура',
    defaultTemplate: defaultInstructionText('architecture-template'),
    protocol: builtinProtocol('architecture-protocol') as string,
    defaultReviewInstruction: defaultInstructionText('architecture-review-instruction'),
    reviewSkillAuthoring: builtinProtocol('architecture-review-skill-authoring') as string,
  },
  qa: {
    templateType: 'qa-template', reviewInstructionType: 'qa-review-instruction', reviewSkillType: 'qa-review-skill',
    idPrefix: 'Q', title: 'QA',
    defaultTemplate: defaultInstructionText('qa-template'),
    protocol: builtinProtocol('qa-protocol') as string,
    defaultReviewInstruction: defaultInstructionText('qa-review-instruction'),
    reviewSkillAuthoring: builtinProtocol('qa-review-skill-authoring') as string,
  },
};
