<?php

namespace app\models;

use yii\db\ActiveRecord;

/**
 * @property string $avatar_url
 */
class User extends ActiveRecord
{
    public static function tableName()
    {
        return '{{%users}}';
    }

    public function getProfile()
    {
        return $this->hasOne(Profile::class, ['user_id' => 'id']);
    }
}
